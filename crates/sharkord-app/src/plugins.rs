//! Native versions of the server plugins' topbar buttons and popovers
//! (`music-bot` and `iptv`). The web client loads React bundles from
//! `/plugin-bundle/<id>/client/index.js`; the native client cannot run those,
//! so this module speaks the same plugin action/push API and draws equivalent
//! controls with egui.

use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, TextureId,
};
use serde_json::{json, Value};
use sharkord_core::model::User;
use tokio::sync::mpsc::UnboundedSender;

use crate::images::ImageCache;
use crate::worker::UiCommand;

pub const MUSIC_PLUGIN: &str = "music-bot";
pub const IPTV_PLUGIN: &str = "iptv";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginPanel {
    Music,
    Iptv,
}

impl PluginPanel {
    fn id(self) -> &'static str {
        match self {
            PluginPanel::Music => "music",
            PluginPanel::Iptv => "iptv",
        }
    }
}

#[derive(Debug, Clone)]
struct MusicQueueItem {
    position: i64,
    label: String,
    invoker_user_id: Option<i64>,
}

struct MusicUi {
    loaded: bool,
    loading: bool,
    busy: bool,
    error: String,
    current_song: Option<String>,
    current_invoker_user_id: Option<i64>,
    current_thumbnail_url: Option<String>,
    stream_active: bool,
    stream_starting: bool,
    playback_started_at_epoch_ms: Option<i64>,
    current_track_duration_seconds: Option<f64>,
    volume: f64,
    volume_pending: bool,
    queue: Vec<MusicQueueItem>,
    query: String,
    fetched_for_channel: Option<i64>,
}

impl Default for MusicUi {
    fn default() -> Self {
        Self {
            loaded: false,
            loading: false,
            busy: false,
            error: String::new(),
            current_song: None,
            current_invoker_user_id: None,
            current_thumbnail_url: None,
            stream_active: false,
            stream_starting: false,
            playback_started_at_epoch_ms: None,
            current_track_duration_seconds: None,
            volume: 50.0,
            volume_pending: false,
            queue: Vec::new(),
            query: String::new(),
            fetched_for_channel: None,
        }
    }
}

#[derive(Debug, Clone)]
struct IptvChannel {
    id: i64,
    name: String,
    group: String,
    logo: Option<String>,
}

struct IptvUi {
    loading: bool,
    busy: bool,
    error: String,
    list_error: String,
    channels: Vec<IptvChannel>,
    channels_requested: bool,
    stream_active: bool,
    stream_starting: bool,
    channel_name: Option<String>,
    channel_logo: Option<String>,
    query: String,
    group: Option<String>,
    group_menu_open: bool,
    fetched_for_channel: Option<i64>,
}

impl Default for IptvUi {
    fn default() -> Self {
        Self {
            loading: false,
            busy: false,
            error: String::new(),
            list_error: String::new(),
            channels: Vec::new(),
            channels_requested: false,
            stream_active: false,
            stream_starting: false,
            channel_name: None,
            channel_logo: None,
            query: String::new(),
            group: None,
            group_menu_open: false,
            fetched_for_channel: None,
        }
    }
}

pub struct PluginUi {
    components: Vec<String>,
    pub panel: Option<PluginPanel>,
    pub anchor: Option<egui::Rect>,
    /// Bumped on every voice join/leave; stale action results are dropped.
    generation: u64,
    music: MusicUi,
    iptv: IptvUi,
    music_bg: Option<((u32, u32), egui::TextureHandle)>,
    popup_hovered: bool,
}

impl Default for PluginUi {
    fn default() -> Self {
        Self {
            components: Vec::new(),
            panel: None,
            anchor: None,
            generation: 0,
            music: MusicUi::default(),
            iptv: IptvUi::default(),
            music_bg: None,
            popup_hovered: false,
        }
    }
}

impl PluginUi {
    pub fn has(&self, plugin_id: &str) -> bool {
        self.components.iter().any(|id| id == plugin_id)
    }

    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    pub fn music_stream_active(&self) -> bool {
        self.music.stream_active
    }

    pub fn iptv_stream_active(&self) -> bool {
        self.iptv.stream_active
    }

    pub fn set_components(&mut self, ids: Vec<String>) {
        self.components = ids;
        let lost = |id: &str| !self.components.iter().any(|c| c == id);
        if lost(MUSIC_PLUGIN) {
            self.music = MusicUi::default();
            self.music_bg = None;
        }
        if lost(IPTV_PLUGIN) {
            self.iptv = IptvUi::default();
        }
        if let Some(panel) = self.panel {
            let still_present = match panel {
                PluginPanel::Music => !lost(MUSIC_PLUGIN),
                PluginPanel::Iptv => !lost(IPTV_PLUGIN),
            };
            if !still_present {
                self.panel = None;
                self.anchor = None;
            }
        }
    }

    pub fn close(&mut self) {
        self.panel = None;
        self.anchor = None;
        self.popup_hovered = false;
        self.music.volume_pending = false;
        self.iptv.group_menu_open = false;
    }

    pub fn toggle(
        &mut self,
        panel: PluginPanel,
        anchor: egui::Rect,
        voice_channel: Option<i64>,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        if self.panel == Some(panel) {
            self.close();
            return;
        }
        self.panel = Some(panel);
        self.anchor = Some(anchor);
        self.ensure_voice_state(voice_channel, cmd_tx);
    }

    pub fn on_voice_joined(
        &mut self,
        channel_id: i64,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        // Moving to another call starts with empty state for the new channel,
        // like the web plugin components do when currentVoiceChannelId changes.
        self.generation = self.generation.wrapping_add(1);
        self.music = MusicUi::default();
        self.iptv.fetched_for_channel = None;
        self.iptv.busy = false;
        self.iptv.error.clear();
        self.iptv.stream_active = false;
        self.iptv.stream_starting = false;
        self.iptv.channel_name = None;
        self.iptv.channel_logo = None;
        self.iptv.group_menu_open = false;
        self.ensure_voice_state(Some(channel_id), cmd_tx);
    }

    pub fn on_voice_left(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.close();
        self.music = MusicUi::default();
        self.iptv = IptvUi::default();
    }

    /// Send the per-voice initial plugin requests (`getPlayerState`,
    /// `getStreamState` and the IPTV channel list) once per voice channel.
    pub fn ensure_voice_state(
        &mut self,
        voice_channel: Option<i64>,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        let Some(vc) = voice_channel else {
            return;
        };
        if self.has(MUSIC_PLUGIN) && self.music.fetched_for_channel != Some(vc) {
            self.music.fetched_for_channel = Some(vc);
            self.music.loading = true;
            self.music.loaded = false;
            self.music.busy = false;
            self.music.error.clear();
            send_action(
                cmd_tx,
                self.generation,
                MUSIC_PLUGIN,
                "getPlayerState",
                Value::Null,
            );
        }
        if self.has(IPTV_PLUGIN) {
            if self.iptv.fetched_for_channel != Some(vc) {
                self.iptv.fetched_for_channel = Some(vc);
                self.iptv.busy = false;
                self.iptv.error.clear();
                send_action(
                    cmd_tx,
                    self.generation,
                    IPTV_PLUGIN,
                    "getStreamState",
                    Value::Null,
                );
            }
            if !self.iptv.channels_requested && !self.iptv.loading {
                self.iptv.channels_requested = true;
                self.iptv.loading = true;
                self.iptv.list_error.clear();
                send_action(
                    cmd_tx,
                    self.generation,
                    IPTV_PLUGIN,
                    "getChannels",
                    json!({ "refresh": false }),
                );
            }
        }
    }

    pub fn on_push(
        &mut self,
        plugin_id: &str,
        data: &Value,
        voice_channel: Option<i64>,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        match plugin_id {
            MUSIC_PLUGIN => {
                let Some(vc) = voice_channel else { return };
                if data.get("channelId").and_then(Value::as_i64) != Some(vc) {
                    return;
                }
                if let Some(player) = data.get("player").filter(|v| v.is_object()) {
                    self.music.apply_snapshot(player);
                }
            }
            IPTV_PLUGIN => {
                if data.get("scanChanged").and_then(Value::as_bool) == Some(true) {
                    if self.iptv.channels_requested && !self.iptv.loading {
                        self.iptv.loading = true;
                        send_action(
                            cmd_tx,
                            self.generation,
                            IPTV_PLUGIN,
                            "getChannels",
                            json!({ "refresh": false }),
                        );
                    }
                    return;
                }
                let Some(vc) = voice_channel else { return };
                if data.get("channelId").and_then(Value::as_i64) != Some(vc) {
                    return;
                }
                if let Some(stream) = data.get("stream") {
                    self.iptv.apply_stream(stream);
                }
                if let Some(error) = data.get("error").and_then(Value::as_str) {
                    if !error.is_empty() {
                        self.iptv.error = error.to_string();
                    }
                }
            }
            _ => {}
        }
    }

    pub fn on_action_result(
        &mut self,
        plugin_id: &str,
        action_name: &str,
        generation: u64,
        result: Result<Value, String>,
    ) {
        if generation != self.generation {
            return;
        }
        match plugin_id {
            MUSIC_PLUGIN => match action_name {
                "getPlayerState" => {
                    self.music.loading = false;
                    self.music.loaded = true;
                    match result {
                        Ok(value) => {
                            self.music.apply_snapshot(&value);
                            self.music.error.clear();
                        }
                        Err(error) => {
                            self.music.error = error;
                            // Allow the next open/join to try again.
                            self.music.fetched_for_channel = None;
                        }
                    }
                }
                _ => {
                    self.music.busy = false;
                    match result {
                        Ok(value) => {
                            if let Some(player) =
                                value.get("player").filter(|v| v.is_object())
                            {
                                self.music.apply_snapshot(player);
                            }
                            self.music.error.clear();
                        }
                        Err(error) => self.music.error = error,
                    }
                }
            },
            IPTV_PLUGIN => match action_name {
                "getChannels" => {
                    self.iptv.loading = false;
                    match result {
                        Ok(value) => {
                            let (channels, error) = parse_iptv_channels(&value);
                            self.iptv.channels = channels;
                            self.iptv.list_error = error;
                            if self
                                .iptv
                                .group
                                .as_ref()
                                .is_some_and(|g| !self.iptv.channels.iter().any(|c| &c.group == g))
                            {
                                self.iptv.group = None;
                                self.iptv.group_menu_open = false;
                            }
                        }
                        Err(error) => {
                            self.iptv.list_error = error;
                        }
                    }
                }
                "getStreamState" => match result {
                    Ok(value) => {
                        self.iptv.apply_stream(&value);
                    }
                    Err(_) => {
                        // The next join/open can retry this optional state call.
                        self.iptv.fetched_for_channel = None;
                    }
                },
                _ => {
                    self.iptv.busy = false;
                    match result {
                        Ok(value) => {
                            self.iptv.apply_stream(&value);
                            self.iptv.error.clear();
                        }
                        Err(error) => self.iptv.error = error,
                    }
                }
            },
            _ => {}
        }
    }
}

impl MusicUi {
    fn apply_snapshot(&mut self, value: &Value) {
        self.current_song = value
            .get("currentSong")
            .and_then(Value::as_str)
            .map(str::to_string);
        self.current_invoker_user_id = value.get("currentInvokerUserId").and_then(Value::as_i64);
        self.current_thumbnail_url = value
            .get("currentThumbnailUrl")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .map(str::to_string);
        self.stream_active = value
            .get("streamActive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.stream_starting = value
            .get("streamStarting")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.playback_started_at_epoch_ms = value
            .get("playbackStartedAtEpochMs")
            .and_then(Value::as_i64);
        self.current_track_duration_seconds = value
            .get("currentTrackDurationSeconds")
            .and_then(Value::as_f64);
        if let Some(volume) = value.get("volume").and_then(Value::as_f64) {
            self.volume = volume.clamp(0.0, 100.0);
        }
        self.queue = value
            .get("queue")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        let label = item
                            .get("label")
                            .and_then(Value::as_str)
                            .or_else(|| item.get("title").and_then(Value::as_str))
                            .unwrap_or("")
                            .to_string();
                        if label.is_empty() {
                            return None;
                        }
                        Some(MusicQueueItem {
                            position: item
                                .get("position")
                                .and_then(Value::as_i64)
                                .unwrap_or(index as i64 + 1),
                            label,
                            invoker_user_id: item
                                .get("invokerUserId")
                                .and_then(Value::as_i64),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.loaded = true;
        self.loading = false;
    }
}

impl IptvUi {
    fn apply_stream(&mut self, value: &Value) {
        let Some(obj) = value.as_object() else {
            self.stream_active = false;
            self.stream_starting = false;
            self.channel_name = None;
            self.channel_logo = None;
            return;
        };
        self.stream_active = obj
            .get("streamActive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.stream_starting = obj
            .get("streamStarting")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.channel_name = obj
            .get("channelName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.channel_logo = obj
            .get("channelLogo")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
}

fn parse_iptv_channels(value: &Value) -> (Vec<IptvChannel>, String) {
    let error = value
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let list = value
        .get("channels")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| value.as_array().cloned())
        .unwrap_or_default();
    let channels = list
        .iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_i64)
                .or_else(|| item.get("id").and_then(Value::as_str)?.parse::<i64>().ok())?;
            let name = item.get("name").and_then(Value::as_str)?.to_string();
            let group = item
                .get("group")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let logo = item
                .get("logo")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(IptvChannel {
                id,
                name,
                group,
                logo,
            })
        })
        .collect();
    (channels, error)
}

fn send_action(
    cmd_tx: &UnboundedSender<UiCommand>,
    generation: u64,
    plugin_id: &str,
    action_name: &str,
    payload: Value,
) {
    let _ = cmd_tx.send(UiCommand::PluginAction {
        plugin_id: plugin_id.to_string(),
        action_name: action_name.to_string(),
        payload,
        generation,
    });
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn resolve_url(base_url: &str, url: &str) -> String {
    let url = url.trim();
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("data:") {
        url.to_string()
    } else if url.starts_with('/') {
        format!("{}{}", base_url.trim_end_matches('/'), url)
    } else {
        format!("{}/{}", base_url.trim_end_matches('/'), url)
    }
}

fn fmt_time(seconds: Option<f64>) -> String {
    match seconds {
        Some(s) if s.is_finite() => {
            let total = s.max(0.0).floor() as u64;
            format!("{}:{:02}", total / 60, total % 60)
        }
        _ => "--:--".to_string(),
    }
}

/// Draw the plugin topbar buttons. The caller's layout is right-to-left, so
/// the first button added ends up closest to the members toggle (rightmost):
/// visual order from the left is music note, TV, members, like the web header.
pub fn topbar_buttons(
    ui: &mut egui::Ui,
    plugins: &mut PluginUi,
    voice_channel: Option<i64>,
    cmd_tx: &UnboundedSender<UiCommand>,
    button: impl Fn(&mut egui::Ui, crate::app::CallIcon, bool, &str) -> egui::Response,
) {
    let Some(vc) = voice_channel else {
        return;
    };
    let entries = [
        (
            PluginPanel::Iptv,
            IPTV_PLUGIN,
            crate::app::CallIcon::Tv,
            tr!("IPTV-kanaler", "IPTV channels"),
            plugins.iptv_stream_active(),
            LIVE_RED,
        ),
        (
            PluginPanel::Music,
            MUSIC_PLUGIN,
            crate::app::CallIcon::MusicNote,
            tr!("Musikafspiller", "Music player"),
            plugins.music_stream_active(),
            MUSIC_ACCENT,
        ),
    ];
    for (panel, plugin_id, icon, tooltip, active_dot, dot_color) in entries {
        if !plugins.has(plugin_id) {
            continue;
        }
        let is_open = plugins.panel == Some(panel);
        let resp = button(ui, icon, is_open, tooltip);
        if active_dot {
            let center = egui::pos2(resp.rect.right() - 6.0, resp.rect.top() + 6.0);
            ui.painter().circle_filled(center, 3.4, dot_color);
        }
        if is_open {
            plugins.anchor = Some(resp.rect);
        }
        if resp.clicked() {
            plugins.toggle(panel, resp.rect, Some(vc), cmd_tx);
        }
    }
}

pub fn render_popup(
    ctx: &egui::Context,
    plugins: &mut PluginUi,
    voice_channel: Option<i64>,
    base_url: &str,
    users: &[User],
    images: &mut ImageCache,
    cmd_tx: &UnboundedSender<UiCommand>,
) {
    let Some(panel) = plugins.panel else {
        return;
    };
    let Some(_vc) = voice_channel else {
        plugins.close();
        return;
    };
    let present = match panel {
        PluginPanel::Music => plugins.has(MUSIC_PLUGIN),
        PluginPanel::Iptv => plugins.has(IPTV_PLUGIN),
    };
    if !present {
        plugins.close();
        return;
    }
    let screen = ctx.content_rect();
    let anchor = plugins.anchor.unwrap_or_else(|| {
        egui::Rect::from_min_size(pos2(screen.right() - 80.0, 48.0), vec2(0.0, 0.0))
    });
    let width = match panel {
        PluginPanel::Music => 380.0_f32,
        PluginPanel::Iptv => 600.0_f32,
    }
    .min((screen.width() - 20.0).max(260.0));
    let mut pos = pos2(anchor.right() - width, anchor.bottom() + 6.0);
    pos.x = pos
        .x
        .clamp(screen.left() + 10.0, (screen.right() - width - 10.0).max(screen.left() + 10.0));
    pos.y = pos
        .y
        .min((screen.bottom() - 140.0).max(screen.top() + 10.0));
    let available_height = (screen.bottom() - pos.y - 12.0).max(160.0);
    let iptv_max_height = 560.0_f32
        .min(screen.height() * 0.8)
        .min(available_height);
    let generation = plugins.generation;
    let panel_hovered = plugins.popup_hovered;
    let panel_height_hint = plugins
        .music_bg
        .as_ref()
        .map(|((_, h), _)| *h as f32 / ctx.pixels_per_point().max(1.0))
        .unwrap_or(340.0);

    let area = egui::Area::new(egui::Id::new(("plugin_popover", panel.id())))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| match panel {
            PluginPanel::Music => {
                let bg_idx = ui.painter().add(Shape::Noop);
                let content = egui::Frame::new()
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        music_panel_ui(
                            ui,
                            plugins,
                            base_url,
                            users,
                            images,
                            cmd_tx,
                            generation,
                            panel_hovered,
                            panel_height_hint,
                        );
                    });
                let rect = content.response.rect;
                let ppp = ctx.pixels_per_point().max(1.0);
                let w_px = (rect.width() * ppp).ceil().max(1.0) as usize;
                let h_px = (rect.height() * ppp).ceil().max(1.0) as usize;
                let key = (w_px as u32, h_px as u32);
                let needs_rebuild = match &plugins.music_bg {
                    Some((cached, _)) => *cached != key,
                    None => true,
                };
                if needs_rebuild {
                    let image = build_music_bg_image(w_px, h_px, ppp, 14.0);
                    let handle = ctx.load_texture(
                        format!("music_panel_bg_{}x{}", w_px, h_px),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    plugins.music_bg = Some((key, handle));
                }
                if let Some((_, handle)) = &plugins.music_bg {
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    let image_shape = Shape::image(handle.id(), rect, uv, Color32::WHITE);
                    let border_shape = Shape::rect_stroke(
                        rect,
                        14.0,
                        Stroke::new(1.0_f32, MUSIC_BORDER),
                        StrokeKind::Inside,
                    );
                    ui.painter()
                        .set(bg_idx, Shape::Vec(vec![image_shape, border_shape]));
                }
            }
            PluginPanel::Iptv => {
                egui::Frame::new()
                    .fill(IPTV_BG)
                    .stroke(Stroke::new(1.0_f32, white_a(26)))
                    .corner_radius(6.0)
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        iptv_panel_ui(
                            ui,
                            plugins,
                            base_url,
                            images,
                            cmd_tx,
                            iptv_max_height,
                            generation,
                        );
                    });
            }
        });

    let rect = area.response.rect;
    let hover_pos = ctx.input(|i| i.pointer.hover_pos());
    let pointer = ctx.input(|i| i.pointer.interact_pos());
    let clicked = ctx.input(|i| i.pointer.any_click());
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    plugins.popup_hovered = hover_pos.is_some_and(|p| rect.contains(p));
    let inside_trigger = |p: egui::Pos2| rect.contains(p) || anchor.contains(p);
    let closed = escape || (clicked && pointer.map_or(true, |p| !inside_trigger(p)));
    if closed {
        plugins.close();
    }
}

// ---------------------------------------------------------------------------
// Shared constants and drawing helpers
// ---------------------------------------------------------------------------

const MUSIC_TEXT: Color32 = Color32::from_rgb(255, 255, 255);
const MUSIC_MUTED: Color32 = Color32::from_rgb(167, 167, 167);
const MUSIC_SUB: Color32 = Color32::from_rgb(179, 179, 179);
const MUSIC_TRACK: Color32 = Color32::from_rgb(77, 77, 77);
const MUSIC_ROW_HOVER: Color32 = Color32::from_rgb(31, 31, 31);
const MUSIC_BORDER: Color32 = Color32::from_rgb(42, 42, 42);
const MUSIC_DIVIDER: Color32 = Color32::from_rgb(36, 36, 36);
const MUSIC_SEARCH_BG: Color32 = Color32::from_rgb(36, 36, 36);
const MUSIC_SEARCH_FOCUS_BG: Color32 = Color32::from_rgb(42, 42, 42);
const MUSIC_SEARCH_STROKE: Color32 = Color32::from_rgb(77, 77, 77);
const MUSIC_ART_BG: Color32 = Color32::from_rgb(40, 40, 40);
const MUSIC_ACCENT: Color32 = Color32::from_rgb(30, 215, 96);
const MUSIC_ACCENT_HOVER: Color32 = Color32::from_rgb(36, 224, 101);
const MUSIC_NOTE: Color32 = Color32::from_rgb(245, 163, 163);
const MUSIC_ART_FALLBACK: Color32 = Color32::from_rgb(106, 106, 106);
const MUSIC_SCROLL_THUMB: Color32 = Color32::from_rgb(77, 77, 77);
const MUSIC_SCROLL_THUMB_HOVER: Color32 = Color32::from_rgb(106, 106, 106);

const IPTV_BG: Color32 = Color32::from_rgb(23, 23, 23);
const IPTV_MUTED_BG: Color32 = Color32::from_rgb(38, 38, 38);
const IPTV_TEXT: Color32 = Color32::from_rgb(250, 250, 250);
const IPTV_MUTED_TEXT: Color32 = Color32::from_rgb(163, 163, 163);
const IPTV_RING: Color32 = Color32::from_rgb(115, 115, 115);
const IPTV_NOTE: Color32 = Color32::from_rgb(163, 163, 163);
const IPTV_DESTRUCTIVE: Color32 = Color32::from_rgb(255, 100, 103);
const IPTV_DOT: Color32 = Color32::from_rgb(255, 100, 103);
const LIVE_RED: Color32 = IPTV_DOT;

fn white_a(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(a, a, a, a)
}

fn with_opacity(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

fn blend_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| -> u8 {
        (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
    )
}

type TextGalley = std::sync::Arc<egui::epaint::text::Galley>;

fn layout_job_galley(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    width: Option<f32>,
    max_rows: usize,
    letter_spacing: f32,
) -> TextGalley {
    let mut job = egui::epaint::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(size),
            color,
            extra_letter_spacing: letter_spacing,
            ..Default::default()
        },
    );
    job.wrap = egui::epaint::text::TextWrapping {
        max_width: width.unwrap_or(f32::INFINITY),
        max_rows,
        break_anywhere: width.is_some(),
        overflow_character: Some('…'),
    };
    ui.ctx().fonts_mut(|f| f.layout_job(job))
}

fn layout_line(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    _strong: bool,
) -> TextGalley {
    layout_job_galley(ui, text, size, color, None, usize::MAX, 0.0)
}

fn layout_line_spaced(
    ui: &egui::Ui,
    text: &str,
    size: f32,
    color: Color32,
    letter_spacing: f32,
) -> TextGalley {
    layout_job_galley(ui, text, size, color, None, usize::MAX, letter_spacing)
}

fn layout_wrapped(
    ui: &egui::Ui,
    text: &str,
    width: f32,
    size: f32,
    color: Color32,
    _strong: bool,
) -> TextGalley {
    layout_job_galley(ui, text, size, color, Some(width.max(1.0)), usize::MAX, 0.0)
}

fn layout_clamped(
    ui: &egui::Ui,
    text: &str,
    width: f32,
    size: f32,
    color: Color32,
    _strong: bool,
    max_lines: usize,
) -> TextGalley {
    layout_job_galley(
        ui,
        text,
        size,
        color,
        Some(width.max(1.0)),
        max_lines,
        0.0,
    )
}

fn paint_galley_at(
    painter: &egui::Painter,
    top_left: egui::Pos2,
    galley: TextGalley,
    fallback: Color32,
) {
    painter.galley(top_left, galley, fallback);
}

fn paint_galley_aligned(
    painter: &egui::Painter,
    pos: egui::Pos2,
    align: Align2,
    galley: TextGalley,
    color: Color32,
) {
    let top_left = align.anchor_size(pos, galley.size()).min;
    painter.galley(top_left, galley, color);
}

fn paint_simple_text(
    ui: &egui::Ui,
    pos: egui::Pos2,
    align: Align2,
    text: &str,
    size: f32,
    color: Color32,
    strong: bool,
) {
    let galley = layout_line(ui, text, size, color, strong);
    paint_galley_aligned(ui.painter(), pos, align, galley, color);
}

fn pointer_in(ui: &egui::Ui, rect: Rect) -> bool {
    ui.ctx()
        .pointer_hover_pos()
        .is_some_and(|p| rect.contains(p) && ui.clip_rect().contains(p))
}

fn apply_scroll_style(ui: &mut egui::Ui, thumb: Color32, hover_thumb: Color32) {
    let mut scroll = egui::style::ScrollStyle::solid();
    scroll.bar_width = 8.0;
    scroll.handle_min_length = 24.0;
    scroll.bar_inner_margin = 0.0;
    scroll.bar_outer_margin = 0.0;
    ui.spacing_mut().scroll = scroll;
    let visuals = &mut ui.style_mut().visuals;
    visuals.extreme_bg_color = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_fill = thumb;
    visuals.widgets.hovered.bg_fill = hover_thumb;
    visuals.widgets.active.bg_fill = hover_thumb;
    visuals.widgets.inactive.weak_bg_fill = thumb;
    visuals.widgets.hovered.weak_bg_fill = hover_thumb;
    visuals.widgets.active.weak_bg_fill = hover_thumb;
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(4);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(4);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(4);
}

fn uv_full() -> Rect {
    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
}

/// UV rectangle for CSS object-fit: cover (center crop, no stretching).
fn cover_uv(ctx: &egui::Context, tex: TextureId, dest: egui::Vec2) -> Rect {
    let Some(tex_size) = texture_size(ctx, tex) else {
        return uv_full();
    };
    let dest_aspect = dest.x / dest.y.max(1.0);
    let tex_aspect = tex_size.x / tex_size.y.max(1.0);
    if tex_aspect > dest_aspect {
        let visible = (dest_aspect / tex_aspect).clamp(0.0, 1.0);
        let u0 = (1.0 - visible) * 0.5;
        Rect::from_min_max(pos2(u0, 0.0), pos2(1.0 - u0, 1.0))
    } else {
        let visible = (tex_aspect / dest_aspect).clamp(0.0, 1.0);
        let v0 = (1.0 - visible) * 0.5;
        Rect::from_min_max(pos2(0.0, v0), pos2(1.0, 1.0 - v0))
    }
}

fn texture_size(ctx: &egui::Context, tex: TextureId) -> Option<egui::Vec2> {
    ctx.tex_manager()
        .read()
        .meta(tex)
        .map(|meta| vec2(meta.resolution[0].max(1) as f32, meta.resolution[1].max(1) as f32))
}

fn contain_rect(rect: Rect, tex_size: egui::Vec2) -> Rect {
    let scale = (rect.width() / tex_size.x).min(rect.height() / tex_size.y);
    if !scale.is_finite() || scale <= 0.0 {
        return rect;
    }
    Rect::from_center_size(rect.center(), tex_size * scale)
}

/// Mask the corners of an image rect with the background color to get rounded
/// corners without a rounded clip rectangle.
fn paint_corner_masks(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    color: Color32,
) {
    let r = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    if r <= 0.25 {
        return;
    }
    let segs = 6usize;
    let mask_corner = |center: egui::Pos2, outer: egui::Pos2, a0: f32, a1: f32| {
        let mut pts = Vec::with_capacity(segs + 2);
        pts.push(outer);
        for i in 0..=segs {
            let t = i as f32 / segs as f32;
            let a = a0 + (a1 - a0) * t;
            pts.push(pos2(center.x + r * a.cos(), center.y + r * a.sin()));
        }
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    };
    // Top-left
    mask_corner(
        pos2(rect.left() + r, rect.top() + r),
        rect.left_top(),
        -std::f32::consts::FRAC_PI_2,
        -std::f32::consts::PI,
    );
    // Top-right
    mask_corner(
        pos2(rect.right() - r, rect.top() + r),
        rect.right_top(),
        -std::f32::consts::FRAC_PI_2,
        0.0,
    );
    // Bottom-right
    mask_corner(
        pos2(rect.right() - r, rect.bottom() - r),
        rect.right_bottom(),
        0.0,
        std::f32::consts::FRAC_PI_2,
    );
    // Bottom-left
    mask_corner(
        pos2(rect.left() + r, rect.bottom() - r),
        rect.left_bottom(),
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
    );
}

/// Draw an `object-fit: contain` image inside `rect`, clipped to rounded corners
/// whose background is `bg_color`.
fn paint_contain_rounded(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: Rect,
    padding: f32,
    radius: f32,
    tex: TextureId,
    bg_color: Color32,
    tint: Color32,
) {
    painter.rect_filled(rect, radius, bg_color);
    if let Some(size) = texture_size(ctx, tex) {
        let dest = contain_rect(rect.shrink(padding), size);
        painter.image(tex, dest, uv_full(), tint);
    }
    paint_corner_masks(painter, rect, radius, bg_color);
}

// ---------------------------------------------------------------------------
// Vector icons (lucide geometry as used by the web plugin bundles)
// ---------------------------------------------------------------------------

struct IconPen<'a> {
    painter: &'a egui::Painter,
    center: Pos2,
    scale: f32,
    color: Color32,
    stroke_w: f32,
}

impl<'a> IconPen<'a> {
    fn new(painter: &'a egui::Painter, center: Pos2, size: f32, color: Color32) -> Self {
        Self {
            painter,
            center,
            scale: size / 24.0,
            color,
            stroke_w: 2.0,
        }
    }

    fn at(&self, x: f32, y: f32) -> Pos2 {
        pos2(
            self.center.x + (x - 12.0) * self.scale,
            self.center.y + (y - 12.0) * self.scale,
        )
    }

    fn width(&self) -> f32 {
        (self.stroke_w * self.scale).max(1.0)
    }

    fn polyline(&self, pts: &[(f32, f32)], closed: bool) {
        if pts.is_empty() {
            return;
        }
        let mut points: Vec<Pos2> = pts.iter().map(|&(x, y)| self.at(x, y)).collect();
        if closed {
            points.push(points[0]);
        }
        let w = self.width();
        self.painter
            .add(Shape::line(points.clone(), Stroke::new(w, self.color)));
        for point in &points {
            self.painter.circle_filled(*point, w * 0.5, self.color);
        }
    }

    fn circle_stroke(&self, cx: f32, cy: f32, r: f32) {
        self.painter
            .circle_stroke(self.at(cx, cy), r * self.scale, Stroke::new(self.width(), self.color));
    }

    fn circle_filled(&self, cx: f32, cy: f32, r: f32) {
        self.painter
            .circle_filled(self.at(cx, cy), r * self.scale, self.color);
    }

    fn polygon_filled(&self, pts: &[(f32, f32)]) {
        let points: Vec<Pos2> = pts.iter().map(|&(x, y)| self.at(x, y)).collect();
        self.painter
            .add(Shape::convex_polygon(points, self.color, Stroke::NONE));
    }

    fn rounded_rect_filled(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.at(x0, y0), self.at(x1, y1));
        self.painter.rect_filled(rect, r * self.scale, self.color);
    }

    fn rounded_rect_stroke(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.at(x0, y0), self.at(x1, y1));
        self.painter.rect_stroke(
            rect,
            r * self.scale,
            Stroke::new(self.width(), self.color),
            StrokeKind::Inside,
        );
    }

    fn arc(
        &self,
        cx: f32,
        cy: f32,
        r: f32,
        a0: f32,
        a1: f32,
        segments: usize,
    ) -> Vec<(f32, f32)> {
        let mut out = Vec::with_capacity(segments + 1);
        for i in 0..=segments {
            let t = i as f32 / segments as f32;
            let a = a0 + (a1 - a0) * t;
            out.push((cx + r * a.cos(), cy + r * a.sin()));
        }
        out
    }

    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.polyline(&[(x0, y0), (x1, y1)], false);
    }
}

fn icon_search(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.circle_stroke(11.0, 11.0, 8.0);
    pen.line(21.0, 21.0, 16.66, 16.66);
}

fn icon_music_note(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.polyline(&[(9.0, 18.0), (9.0, 5.0), (21.0, 3.0), (21.0, 16.0)], false);
    pen.circle_stroke(6.0, 18.0, 3.0);
    pen.circle_stroke(18.0, 16.0, 3.0);
}

fn icon_play(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    let verts = [(6.4_f32, 6.2_f32), (6.4, 17.8), (18.0, 12.0)];
    pen.polygon_filled(&verts);
    for (x, y) in verts {
        pen.circle_filled(x, y, 1.9);
    }
}

fn icon_skip(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    let verts = [(5.0_f32, 5.9_f32), (5.0, 18.1), (15.0, 12.0)];
    pen.polygon_filled(&verts);
    for (x, y) in verts {
        pen.circle_filled(x, y, 1.8);
    }
    let w = pen.width();
    let a = pen.at(21.0, 4.0);
    let b = pen.at(21.0, 20.0);
    pen.painter.line_segment([a, b], Stroke::new(w, color));
    pen.painter.circle_filled(a, w * 0.5, color);
    pen.painter.circle_filled(b, w * 0.5, color);
}

fn icon_stop(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.rounded_rect_filled(3.0, 3.0, 21.0, 21.0, 2.0);
}

fn icon_volume(painter: &egui::Painter, center: Pos2, size: f32, color: Color32, muted: bool) {
    let pen = IconPen::new(painter, center, size, color);
    let speaker = [
        (11.0, 4.9),
        (6.6, 8.1),
        (5.4, 8.1),
        (3.0, 8.1),
        (2.8, 8.4),
        (2.8, 15.6),
        (3.0, 15.9),
        (5.4, 15.9),
        (6.6, 15.9),
        (11.0, 19.1),
    ];
    pen.polyline(&speaker, true);
    if muted {
        pen.line(2.0, 2.0, 22.0, 22.0);
        let small = pen.arc(13.0, 12.0, 5.0, -std::f32::consts::FRAC_PI_4, -0.22, 5);
        pen.polyline(&small, false);
        let outer = pen.arc(13.0, 12.0, 9.0, -std::f32::consts::FRAC_PI_4, -0.35, 6);
        pen.polyline(&outer, false);
    } else {
        let small = pen.arc(13.0, 12.0, 5.0, -std::f32::consts::FRAC_PI_4, std::f32::consts::FRAC_PI_4, 10);
        pen.polyline(&small, false);
        let outer = pen.arc(13.0, 12.0, 9.0, -std::f32::consts::FRAC_PI_4, std::f32::consts::FRAC_PI_4, 14);
        pen.polyline(&outer, false);
    }
}

fn icon_x(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.line(18.0, 6.0, 6.0, 18.0);
    pen.line(6.0, 6.0, 18.0, 18.0);
}

fn icon_chevron_down(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.polyline(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)], false);
}

fn icon_check(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.polyline(&[(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)], false);
}

fn icon_refresh(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    let arc = pen.arc(
        12.0,
        12.0,
        9.0,
        0.0,
        std::f32::consts::PI * 1.5,
        26,
    );
    pen.polyline(&arc, false);
    pen.polyline(&[(12.0, 3.0), (15.2, 3.7), (18.5, 5.5), (21.0, 8.0)], false);
    pen.polyline(&[(21.0, 3.0), (21.0, 8.0), (16.0, 8.0)], false);
}

fn icon_tv(painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let pen = IconPen::new(painter, center, size, color);
    pen.polyline(&[(17.0, 2.0), (12.0, 7.0), (7.0, 2.0)], false);
    pen.rounded_rect_stroke(2.0, 7.0, 22.0, 22.0, 2.0);
}

fn paint_spinner(ui: &egui::Ui, center: Pos2, size: f32, color: Color32) {
    let t = ui.input(|i| i.time) as f32;
    let start = t * 4.2;
    let r = size * 0.5;
    let mut pts = Vec::new();
    let segs = 10;
    for i in 0..=segs {
        let f = i as f32 / segs as f32;
        let a = start + f * std::f32::consts::PI * 1.45;
        pts.push(pos2(center.x + r * a.cos(), center.y + r * a.sin()));
    }
    let stroke = Stroke::new(1.5_f32, color);
    ui.painter().add(Shape::line(pts.clone(), stroke));
    let w = 1.5_f32;
    ui.painter().circle_filled(pts[0], w * 0.5, color);
    if let Some(last) = pts.last() {
        ui.painter().circle_filled(*last, w * 0.5, color);
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(60));
}

// ---------------------------------------------------------------------------
// Music player panel (mirrors the web `music-bot` bundle styles)
// ---------------------------------------------------------------------------

enum MusicAction {
    Play(String),
    Stop,
    Skip,
    Volume(f64),
    Jump(i64),
    Remove(i64),
}

fn gradient_color(t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let top = Color32::from_rgb(28, 42, 32);
    let mid = Color32::from_rgb(20, 20, 20);
    let bottom = Color32::from_rgb(18, 18, 18);
    if t <= 0.38 {
        blend_color(top, mid, t / 0.38)
    } else {
        blend_color(mid, bottom, (t - 0.38) / 0.62)
    }
}

fn rounded_rect_sdf(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let cx = w * 0.5;
    let cy = h * 0.5;
    let qx = (x - cx).abs() - (cx - r);
    let qy = (y - cy).abs() - (cy - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

fn build_music_bg_image(w_px: usize, h_px: usize, ppp: f32, radius_pts: f32) -> egui::ColorImage {
    let mut pixels = Vec::with_capacity(w_px * h_px);
    let w_f = w_px as f32;
    let h_f = h_px as f32;
    let r_px = radius_pts * ppp;
    for y in 0..h_px {
        let py = y as f32 + 0.5;
        let t = py / h_f;
        let base = gradient_color(t);
        for x in 0..w_px {
            let px = x as f32 + 0.5;
            let sdf = rounded_rect_sdf(px, py, w_f, h_f, r_px);
            let coverage = (0.5 - sdf).clamp(0.0, 1.0);
            let a = (coverage * 255.0).round() as u8;
            let premul = |c: u8| -> u8 { ((c as f32) * coverage).round() as u8 };
            pixels.push(Color32::from_rgba_premultiplied(
                premul(base.r()),
                premul(base.g()),
                premul(base.b()),
                a,
            ));
        }
    }
    egui::ColorImage::new([w_px, h_px], pixels)
}

#[allow(clippy::too_many_arguments)]
fn music_panel_ui(
    ui: &mut egui::Ui,
    plugins: &mut PluginUi,
    base_url: &str,
    users: &[User],
    images: &mut ImageCache,
    cmd_tx: &UnboundedSender<UiCommand>,
    generation: u64,
    panel_hovered: bool,
    panel_height_hint: f32,
) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let panel_w = ui.available_width();
    let origin_x = ui.cursor().min.x;
    let origin_y = ui.cursor().min.y;
    let music = &mut plugins.music;
    let mut action: Option<MusicAction> = None;

    let busy = music.busy;
    let stream_active = music.stream_active;
    let stream_starting = music.stream_starting;
    let queue_mode = stream_active || stream_starting;
    let trimmed = music.query.trim().to_string();
    let can_submit = !trimmed.is_empty() && !busy;

    // ---------------------------------------------------------------- search
    let (search_row, _) = ui.allocate_exact_size(vec2(panel_w, 62.0), Sense::hover());
    let search_top = search_row.top() + 12.0;
    let add_label = if queue_mode {
        tr!("Kø", "Queue")
    } else {
        tr!("Afspil", "Play")
    };
    let add_galley = layout_line(ui, add_label, 13.0, Color32::BLACK, true);
    let add_w = add_galley.size().x + 36.0;
    let btn_rect = Rect::from_min_size(
        pos2(search_row.right() - 12.0 - add_w, search_top),
        vec2(add_w, 38.0),
    );
    let field_rect = Rect::from_min_size(
        pos2(search_row.left() + 12.0, search_top),
        vec2((btn_rect.left() - 8.0) - (search_row.left() + 12.0), 38.0),
    );
    let field_id = ui.make_persistent_id("music_search_field");
    let edit_id = ui.make_persistent_id("music_search_input");
    let field_resp = ui.interact(field_rect, field_id, Sense::click());
    if field_resp.clicked() {
        ui.memory_mut(|m| m.request_focus(edit_id));
    }
    let focused = ui.memory(|m| m.has_focus(edit_id));
    let field_bg = if focused {
        MUSIC_SEARCH_FOCUS_BG
    } else {
        MUSIC_SEARCH_BG
    };
    ui.painter().rect_filled(field_rect, 19.0, field_bg);
    if focused {
        ui.painter().rect_stroke(
            field_rect,
            19.0,
            Stroke::new(1.0_f32, MUSIC_SEARCH_STROKE),
            StrokeKind::Inside,
        );
    }
    if field_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }
    icon_search(
        ui.painter(),
        pos2(field_rect.left() + 14.0 + 8.0, field_rect.center().y),
        16.0,
        MUSIC_MUTED,
    );
    let edit_rect = Rect::from_min_size(
        pos2(field_rect.left() + 40.0, field_rect.center().y - 11.0),
        vec2((field_rect.width() - 40.0 - 14.0).max(20.0), 22.0),
    );
    let search_placeholder = tr!("Søg eller indsæt et link", "Search or paste a link");
    let edit_resp = ui.put(
        edit_rect,
        egui::TextEdit::singleline(&mut music.query)
            .id(edit_id)
            .frame(egui::Frame::NONE)
            .margin(Margin::same(0))
            .font(FontId::proportional(13.0))
            .text_color(MUSIC_TEXT)
            .hint_text(RichText::new(search_placeholder).size(13.0).color(MUSIC_MUTED))
            .vertical_align(egui::Align::Center)
            .desired_width(edit_rect.width()),
    );
    let enter_pressed = (edit_resp.lost_focus() || focused)
        && ui.input(|i| i.key_pressed(egui::Key::Enter));
    let mut submit = enter_pressed && can_submit;

    let add_id = ui.make_persistent_id("music_search_add");
    let add_sense = if can_submit {
        Sense::click()
    } else {
        Sense::hover()
    };
    let add_resp = ui.interact(btn_rect, add_id, add_sense);
    let add_hovered = can_submit && add_resp.hovered();
    if add_hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let mut draw_btn = btn_rect;
    if add_hovered {
        draw_btn = Rect::from_center_size(btn_rect.center(), btn_rect.size() * 1.04);
    }
    let (btn_fill, btn_text) = if !can_submit {
        (with_opacity(MUSIC_ACCENT, 102), with_opacity(Color32::BLACK, 102))
    } else if add_hovered {
        (MUSIC_ACCENT_HOVER, Color32::BLACK)
    } else {
        (MUSIC_ACCENT, Color32::BLACK)
    };
    ui.painter().rect_filled(draw_btn, 19.0, btn_fill);
    paint_galley_aligned(
        ui.painter(),
        draw_btn.center(),
        Align2::CENTER_CENTER,
        add_galley,
        btn_text,
    );
    if add_resp.clicked() && can_submit {
        submit = true;
    }
    if submit && can_submit {
        let query = trimmed;
        music.query.clear();
        action = Some(MusicAction::Play(query));
    }

    // ------------------------------------------------------------------ hero
    let (hero_rect, _) = ui.allocate_exact_size(vec2(panel_w, 104.0), Sense::hover());
    let art_rect = Rect::from_min_size(
        pos2(hero_rect.left() + 16.0, hero_rect.top() + 4.0),
        vec2(88.0, 88.0),
    );
    // Soft drop shadow: box-shadow 0 8px 24px rgba(0,0,0,.5).
    for (spread, alpha) in [(9.0_f32, 16_u8), (6.0, 22), (3.0, 30), (1.0, 34)] {
        let shadow = art_rect
            .expand(spread)
            .translate(vec2(0.0, 6.0));
        ui.painter().rect_filled(
            shadow,
            8.0 + spread,
            Color32::from_rgba_premultiplied(0, 0, 0, alpha),
        );
    }
    let thumb_url = music
        .current_thumbnail_url
        .as_deref()
        .map(|url| resolve_url(base_url, url));
    let thumb_tex = thumb_url
        .as_deref()
        .and_then(|url| images.texture(ui.ctx(), cmd_tx, url));
    if let Some(tex) = thumb_tex {
        ui.painter().rect_filled(art_rect, 8.0, MUSIC_ART_BG);
        ui.painter().image(
            tex,
            art_rect,
            cover_uv(ui.ctx(), tex, art_rect.size()),
            Color32::WHITE,
        );
        // Mask the image corners with the panel gradient color at that y.
        let segs = 6usize;
        let r = 8.0_f32;
        let panel_h = panel_height_hint.max(60.0);
        let mask_corner = |center: Pos2, outer: Pos2, a0: f32, a1: f32| {
            let mut pts = Vec::with_capacity(segs + 2);
            pts.push(outer);
            for i in 0..=segs {
                let t = i as f32 / segs as f32;
                let a = a0 + (a1 - a0) * t;
                pts.push(pos2(center.x + r * a.cos(), center.y + r * a.sin()));
            }
            let sample_y = (outer.y + center.y) * 0.5 - origin_y;
            let col = gradient_color((sample_y / panel_h).clamp(0.0, 1.0));
            ui.painter()
                .add(Shape::convex_polygon(pts, col, Stroke::NONE));
        };
        mask_corner(
            pos2(art_rect.left() + r, art_rect.top() + r),
            art_rect.left_top(),
            -std::f32::consts::FRAC_PI_2,
            -std::f32::consts::PI,
        );
        mask_corner(
            pos2(art_rect.right() - r, art_rect.top() + r),
            art_rect.right_top(),
            -std::f32::consts::FRAC_PI_2,
            0.0,
        );
        mask_corner(
            pos2(art_rect.right() - r, art_rect.bottom() - r),
            art_rect.right_bottom(),
            0.0,
            std::f32::consts::FRAC_PI_2,
        );
        mask_corner(
            pos2(art_rect.left() + r, art_rect.bottom() - r),
            art_rect.left_bottom(),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        );
    } else {
        ui.painter().rect_filled(art_rect, 8.0, MUSIC_ART_BG);
        if thumb_url.is_none() {
            icon_music_note(ui.painter(), art_rect.center(), 34.0, MUSIC_ART_FALLBACK);
        }
    }
    let text_x = art_rect.right() + 14.0;
    let text_w = (hero_rect.right() - 16.0 - text_x).max(40.0);
    let eyebrow_text = if stream_active {
        tr!("AFSPILLER NU", "NOW PLAYING")
    } else {
        tr!("IDLE", "IDLE")
    };
    let eyebrow_color = if stream_active {
        MUSIC_ACCENT
    } else {
        MUSIC_MUTED
    };
    let eyebrow = layout_line_spaced(ui, eyebrow_text, 10.0, eyebrow_color, 1.2);
    let title_text = if stream_active {
        music
            .current_song
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tr!("Ukendt nummer", "Unknown track").to_string())
    } else if stream_starting {
        tr!("Starter afspilning...", "Starting playback...").to_string()
    } else {
        tr!("Intet afspiller", "Nothing playing").to_string()
    };
    let title = layout_clamped(ui, &title_text, text_w, 16.0, MUSIC_TEXT, true, 2);
    let invoker_name = if stream_active {
        music
            .current_invoker_user_id
            .and_then(|id| users.iter().find(|u| u.id == id).map(|u| u.name.clone()))
    } else {
        None
    };
    let sub_text = if let Some(name) = invoker_name {
        tr_fmt!("Tilføjet af {}", "Added by {}", name)
    } else {
        tr!("Søg ovenfor for at starte køen", "Search above to start the queue").to_string()
    };
    let sub = layout_line(ui, &sub_text, 12.0, MUSIC_SUB, false);
    let eyebrow_h = eyebrow.size().y;
    let title_h = title.size().y;
    let sub_h = sub.size().y;
    let total_text_h = eyebrow_h + 5.0 + title_h + 3.0 + sub_h;
    let mut ty = art_rect.center().y - total_text_h * 0.5;
    paint_galley_at(ui.painter(), pos2(text_x, ty), eyebrow, eyebrow_color);
    ty += eyebrow_h + 5.0;
    paint_galley_at(ui.painter(), pos2(text_x, ty), title, MUSIC_TEXT);
    ty += title_h + 3.0;
    paint_galley_at(ui.painter(), pos2(text_x, ty), sub, MUSIC_SUB);

    // -------------------------------------------------------------- progress
    let duration = music.current_track_duration_seconds;
    let elapsed = if stream_active {
        music.playback_started_at_epoch_ms.map(|start| {
            let secs = ((now_epoch_ms() - start) as f64 / 1000.0).max(0.0);
            match duration {
                Some(total) if total > 0.0 => secs.min(total),
                _ => secs,
            }
        })
    } else {
        None
    };
    if stream_active {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
    }
    let progress = match (elapsed, duration) {
        (Some(e), Some(total)) if total > 0.0 => (e / total).clamp(0.0, 1.0) as f32,
        _ => 0.0,
    };
    let times_galley = layout_line(ui, "0:00", 11.0, MUSIC_MUTED, false);
    let progress_h = 4.0 + 6.0 + times_galley.size().y;
    let (prog_row, _) = ui.allocate_exact_size(vec2(panel_w, progress_h), Sense::hover());
    let bar_rect = Rect::from_min_size(
        pos2(prog_row.left() + 16.0, prog_row.top()),
        vec2((panel_w - 32.0).max(1.0), 4.0),
    );
    ui.painter().rect_filled(bar_rect, 2.0, MUSIC_TRACK);
    if progress > 0.0 {
        let fill = Rect::from_min_size(
            bar_rect.min,
            vec2(bar_rect.width() * progress, bar_rect.height()),
        );
        let fill_color = if panel_hovered {
            MUSIC_ACCENT
        } else {
            MUSIC_TEXT
        };
        ui.painter().rect_filled(fill, 2.0, fill_color);
    }
    let times_y = bar_rect.bottom() + 6.0;
    let elapsed_galley = layout_line(ui, &fmt_time(elapsed), 11.0, MUSIC_MUTED, false);
    let duration_galley = layout_line(ui, &fmt_time(duration), 11.0, MUSIC_MUTED, false);
    paint_galley_at(
        ui.painter(),
        pos2(prog_row.left() + 16.0, times_y),
        elapsed_galley,
        MUSIC_MUTED,
    );
    paint_galley_aligned(
        ui.painter(),
        pos2(prog_row.right() - 16.0, times_y + times_galley.size().y * 0.5),
        Align2::RIGHT_CENTER,
        duration_galley,
        MUSIC_MUTED,
    );

    // -------------------------------------------------------------- controls
    let (controls_rect, _) = ui.allocate_exact_size(vec2(panel_w, 76.0), Sense::hover());
    let controls_center_y = controls_rect.top() + 12.0 + 24.0;
    let can_stop = !busy && stream_active;
    let can_skip = !busy && (stream_active || !music.queue.is_empty());
    // main transport button (48x48 round)
    let main_rect = Rect::from_center_size(
        pos2(controls_rect.center().x - 27.0, controls_center_y),
        vec2(48.0, 48.0),
    );
    let main_id = ui.make_persistent_id("music_ctrl_main");
    let main_resp = ui.interact(
        main_rect,
        main_id,
        if can_stop {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let main_hovered = can_stop && main_resp.hovered();
    if main_hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    } else if !can_stop && main_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
    let draw_main = if main_hovered {
        Rect::from_center_size(main_rect.center(), main_rect.size() * 1.06)
    } else {
        main_rect
    };
    let (main_bg, main_fg) = if can_stop {
        (MUSIC_TEXT, Color32::BLACK)
    } else {
        (with_opacity(Color32::from_rgb(83, 83, 83), 110), with_opacity(Color32::from_rgb(26, 26, 26), 120))
    };
    ui.painter()
        .circle_filled(draw_main.center(), draw_main.width() * 0.5, main_bg);
    if stream_active {
        icon_stop(ui.painter(), draw_main.center(), 20.0, main_fg);
    } else {
        icon_play(ui.painter(), draw_main.center(), 22.0, main_fg);
    }
    let main_resp = main_resp.on_hover_text(if stream_active {
        tr!("Stop afspilning", "Stop playback")
    } else {
        tr!("Intet at stoppe", "Nothing to stop")
    });
    if can_stop && main_resp.clicked() {
        action = Some(MusicAction::Stop);
    }
    // skip button
    let skip_rect = Rect::from_center_size(
        pos2(main_rect.right() + 24.0 + 15.0, controls_center_y),
        vec2(30.0, 30.0),
    );
    let skip_id = ui.make_persistent_id("music_ctrl_skip");
    let skip_resp = ui.interact(
        skip_rect,
        skip_id,
        if can_skip {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let skip_hovered = can_skip && skip_resp.hovered();
    if skip_hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    } else if !can_skip && skip_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
    let skip_icon_rect = if skip_hovered {
        Rect::from_center_size(skip_rect.center(), skip_rect.size() * 1.1)
    } else {
        skip_rect
    };
    let skip_color = if !can_skip {
        with_opacity(MUSIC_SUB, 90)
    } else if skip_hovered {
        MUSIC_TEXT
    } else {
        MUSIC_SUB
    };
    icon_skip(ui.painter(), skip_icon_rect.center(), 22.0, skip_color);
    let skip_resp = skip_resp.on_hover_text(tr!(
        "Spring til næste nummer",
        "Skip to the next track"
    ));
    if can_skip && skip_resp.clicked() {
        action = Some(MusicAction::Skip);
    }
    // volume group (right aligned)
    let vol_w = 16.0 + 6.0 + 72.0;
    let vol_group_rect = Rect::from_center_size(
        pos2(panel_w - 16.0 - vol_w * 0.5 + origin_x, controls_center_y),
        vec2(vol_w, 24.0),
    );
    let vol_hovered = pointer_in(ui, vol_group_rect);
    let vol_icon_color = if vol_hovered {
        MUSIC_TEXT
    } else {
        MUSIC_SUB
    };
    let vol_icon_center = pos2(vol_group_rect.left() + 8.0, controls_center_y);
    icon_volume(
        ui.painter(),
        vol_icon_center,
        16.0,
        vol_icon_color,
        music.volume <= 0.001,
    );
    let slider_hit = Rect::from_center_size(
        pos2(vol_group_rect.right() - 36.0, controls_center_y),
        vec2(72.0, 20.0),
    );
    let can_volume = true;
    let slider_id = ui.make_persistent_id("music_ctrl_volume");
    let slider_resp = ui.interact(
        slider_hit,
        slider_id,
        if can_volume {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    if can_volume && slider_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    } else if !can_volume && slider_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
    if can_volume && (slider_resp.is_pointer_button_down_on() || slider_resp.clicked()) {
        let pointer_x = slider_resp
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
            .map(|p| p.x);
        if let Some(px) = pointer_x {
            let travel = 72.0 - 12.0;
            let frac = ((px - (slider_hit.left() + 6.0)) / travel).clamp(0.0, 1.0);
            let new_volume = (frac * 100.0).round() as f64;
            if (new_volume - music.volume).abs() > 0.01 {
                music.volume = new_volume;
                music.volume_pending = true;
            }
        }
    }
    let pointer_down = ui.input(|i| i.pointer.any_down());
    if music.volume_pending && (slider_resp.drag_stopped() || !pointer_down) {
        music.volume_pending = false;
        action = Some(MusicAction::Volume(music.volume));
    }
    let slider_focused = slider_resp.has_focus();
    let slider_resp = slider_resp.on_hover_text(tr_fmt!(
        "Hovedlydstyrke {}% – gælder fra næste nummer",
        "Master volume {}% — applies from the next track",
        music.volume.round() as i64
    ));
    let _ = slider_resp;
    // draw slider track
    let track_rect = Rect::from_min_size(
        pos2(slider_hit.left(), controls_center_y - 2.0),
        vec2(72.0, 4.0),
    );
    let track_bg = if can_volume {
        MUSIC_TRACK
    } else {
        with_opacity(MUSIC_TRACK, 102)
    };
    ui.painter().rect_filled(track_rect, 2.0, track_bg);
    let frac = (music.volume / 100.0).clamp(0.0, 1.0) as f32;
    if frac > 0.0 {
        let fill = Rect::from_min_size(
            track_rect.min,
            vec2(track_rect.width() * frac, track_rect.height()),
        );
        let fill_col = if vol_hovered {
            MUSIC_ACCENT
        } else {
            MUSIC_TEXT
        };
        let fill_col = if can_volume {
            fill_col
        } else {
            with_opacity(fill_col, 102)
        };
        ui.painter().rect_filled(fill, 2.0, fill_col);
    }
    if (vol_hovered || slider_focused) && can_volume {
        let thumb_x = slider_hit.left() + 6.0 + frac * (72.0 - 12.0);
        ui.painter()
            .circle_filled(pos2(thumb_x, controls_center_y), 6.0, MUSIC_TEXT);
    }

    // ----------------------------------------------------------- error note
    if !music.error.is_empty() {
        let galley = layout_wrapped(ui, &music.error, (panel_w - 32.0).max(40.0), 12.0, MUSIC_NOTE, false);
        let h = galley.size().y + 12.0;
        let (note_row, _) = ui.allocate_exact_size(vec2(panel_w, h), Sense::hover());
        paint_galley_at(
            ui.painter(),
            pos2(note_row.left() + 16.0, note_row.top()),
            galley,
            MUSIC_NOTE,
        );
    }

    // ---------------------------------------------------------- queue / empty
    if music.queue.is_empty() {
        let empty_galley = layout_line(
            ui,
            tr!("Køen er tom.", "The queue is empty."),
            12.0,
            MUSIC_MUTED,
            false,
        );
        let h = 6.0 + empty_galley.size().y + 14.0;
        let (empty_row, _) = ui.allocate_exact_size(vec2(panel_w, h), Sense::hover());
        paint_galley_aligned(
            ui.painter(),
            pos2(panel_w * 0.5 + origin_x, empty_row.top() + 6.0 + empty_galley.size().y * 0.5),
            Align2::CENTER_CENTER,
            empty_galley,
            MUSIC_MUTED,
        );
    } else {
        // Section top border.
        let border_y = ui.cursor().min.y;
        ui.painter().hline(
            (origin_x)..=(origin_x + panel_w),
            border_y + 0.5,
            Stroke::new(1.0_f32, MUSIC_DIVIDER),
        );
        ui.add_space(1.0 + 12.0);
        let list_title = tr!("NÆSTE I KØEN", "NEXT UP");
        let title_galley = layout_line_spaced(ui, list_title, 11.0, MUSIC_SUB, 1.1);
        let count_label = if music.queue.len() == 1 {
            tr!("1 nummer", "1 track").to_string()
        } else {
            tr_fmt!("{} numre", "{} tracks", music.queue.len())
        };
        let count_galley = layout_line(ui, &count_label, 11.0, MUSIC_MUTED, false);
        let head_h = title_galley.size().y.max(count_galley.size().y) + 8.0;
        let (head_row, _) = ui.allocate_exact_size(vec2(panel_w, head_h), Sense::hover());
        let head_center_y = head_row.top() + title_galley.size().y * 0.5;
        paint_galley_aligned(
            ui.painter(),
            pos2(head_row.left() + 16.0, head_center_y),
            Align2::LEFT_CENTER,
            title_galley,
            MUSIC_SUB,
        );
        paint_galley_aligned(
            ui.painter(),
            pos2(head_row.right() - 16.0, head_center_y),
            Align2::RIGHT_CENTER,
            count_galley,
            MUSIC_MUTED,
        );

        let items = music.queue.clone();
        let busy_now = music.busy;
        let list_outer_w = (panel_w - 16.0).max(80.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.set_width(list_outer_w);
                apply_scroll_style(ui, MUSIC_SCROLL_THUMB, MUSIC_SCROLL_THUMB_HOVER);
                egui::ScrollArea::vertical()
                    .id_salt("music_queue_scroll")
                    .max_height(216.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let list_w = ui.available_width();
                        for (index, item) in items.iter().enumerate() {
                            let content_w = (list_w - 16.0 - 24.0 - 10.0 - 10.0 - 22.0).max(40.0);
                            let label_galley =
                                layout_clamped(ui, &item.label, content_w, 13.0, MUSIC_TEXT, false, 2);
                            let invoker = item.invoker_user_id.and_then(|id| {
                                users.iter().find(|u| u.id == id).map(|u| u.name.clone())
                            });
                            let meta_galley = invoker.map(|name| {
                                layout_clamped(
                                    ui,
                                    &tr_fmt!("Tilføjet af {}", "Added by {}", name),
                                    content_w,
                                    11.0,
                                    MUSIC_MUTED,
                                    false,
                                    1,
                                )
                            });
                            let mut body_h = label_galley.size().y;
                            if let Some(meta) = &meta_galley {
                                body_h += 2.0 + meta.size().y;
                            }
                            let content_h = body_h.max(22.0);
                            let row_h = content_h + 14.0;
                            let (row_rect, _) = ui.allocate_exact_size(
                                vec2(list_w, row_h),
                                Sense::hover(),
                            );
                            if !ui.is_rect_visible(row_rect) {
                                continue;
                            }
                            let row_hovered = pointer_in(ui, row_rect);
                            if row_hovered {
                                ui.painter().rect_filled(row_rect, 6.0, MUSIC_ROW_HOVER);
                            }
                            let lead_center = pos2(row_rect.left() + 8.0 + 12.0, row_rect.center().y);
                            let can_jump = !busy_now;
                            let can_remove = !busy_now;
                            let play_rect = Rect::from_center_size(lead_center, vec2(22.0, 22.0));
                            let play_id = ui.id().with(("music_q_play", index, item.position));
                            let play_resp = ui.interact(
                                play_rect,
                                play_id,
                                if can_jump { Sense::click() } else { Sense::hover() },
                            );
                            let play_hovered = row_hovered && can_jump && play_resp.hovered();
                            if row_hovered {
                                if play_hovered {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                } else if !can_jump && play_resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                                }
                                let play_color = if !can_jump {
                                    with_opacity(MUSIC_SUB, 90)
                                } else if play_hovered {
                                    MUSIC_TEXT
                                } else {
                                    MUSIC_SUB
                                };
                                let play_draw_rect = if play_hovered {
                                    Rect::from_center_size(lead_center, vec2(22.0, 22.0) * 1.1)
                                } else {
                                    play_rect
                                };
                                icon_play(ui.painter(), play_draw_rect.center(), 14.0, play_color);
                                let play_resp = play_resp.on_hover_text(tr!(
                                    "Afspil nu",
                                    "Play now"
                                ));
                                if can_jump && play_resp.clicked() {
                                    action = Some(MusicAction::Jump(item.position));
                                }
                            } else {
                                let num_galley = layout_line(
                                    ui,
                                    &item.position.to_string(),
                                    12.0,
                                    MUSIC_MUTED,
                                    false,
                                );
                                paint_galley_aligned(
                                    ui.painter(),
                                    lead_center,
                                    Align2::CENTER_CENTER,
                                    num_galley,
                                    MUSIC_MUTED,
                                );
                            }
                            let label_x = row_rect.left() + 8.0 + 24.0 + 10.0;
                            let label_top = row_rect.top() + 7.0 + (content_h - body_h) * 0.5;
                            paint_galley_at(
                                ui.painter(),
                                pos2(label_x, label_top),
                                label_galley.clone(),
                                MUSIC_TEXT,
                            );
                            if let Some(meta) = meta_galley {
                                paint_galley_at(
                                    ui.painter(),
                                    pos2(label_x, label_top + label_galley.size().y + 2.0),
                                    meta,
                                    MUSIC_MUTED,
                                );
                            }
                            let remove_center =
                                pos2(row_rect.right() - 8.0 - 11.0, row_rect.center().y);
                            let remove_rect = Rect::from_center_size(remove_center, vec2(22.0, 22.0));
                            let remove_id = ui.id().with(("music_q_remove", index, item.position));
                            let remove_resp = ui.interact(
                                remove_rect,
                                remove_id,
                                if can_remove { Sense::click() } else { Sense::hover() },
                            );
                            let remove_hovered =
                                row_hovered && can_remove && remove_resp.hovered();
                            if row_hovered {
                                if remove_hovered {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                } else if !can_remove && remove_resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                                }
                                let remove_color = if remove_hovered {
                                    MUSIC_TEXT
                                } else {
                                    MUSIC_SUB
                                };
                                let remove_draw = if remove_hovered {
                                    Rect::from_center_size(remove_center, vec2(22.0, 22.0) * 1.1)
                                } else {
                                    remove_rect
                                };
                                icon_x(
                                    ui.painter(),
                                    remove_draw.center(),
                                    14.0,
                                    remove_color,
                                );
                                let remove_resp = remove_resp.on_hover_text(tr!(
                                    "Fjern fra køen",
                                    "Remove from queue"
                                ));
                                if can_remove && remove_resp.clicked() {
                                    action = Some(MusicAction::Remove(item.position));
                                }
                            }
                        }
                    });
            });
        });
        ui.add_space(10.0);
    }

    if let Some(action) = action {
        let (name, payload) = match action {
            MusicAction::Play(query) => ("playMusic", json!({ "query": query })),
            MusicAction::Stop => ("stopMusic", json!({})),
            MusicAction::Skip => ("nextMusic", json!({})),
            MusicAction::Volume(volume) => {
                ("setVolume", json!({ "volume": volume.round() as i64 }))
            }
            MusicAction::Jump(position) => {
                ("jumpToQueueItem", json!({ "position": position }))
            }
            MusicAction::Remove(position) => {
                ("removeQueueItem", json!({ "position": position }))
            }
        };
        music.busy = true;
        send_action(cmd_tx, generation, MUSIC_PLUGIN, name, payload);
    }
}

// ---------------------------------------------------------------------------
// IPTV panel (mirrors the web `iptv` bundle styles)
// ---------------------------------------------------------------------------

enum IptvAction {
    Reload,
    Stop,
    Play(i64),
}

fn filtered_channel_indices(
    channels: &[IptvChannel],
    group: Option<&str>,
    query: &str,
) -> Vec<usize> {
    let query_lower = query.trim().to_lowercase();
    channels
        .iter()
        .enumerate()
        .filter(|(_, channel)| {
            (group.is_none() || group == Some(channel.group.as_str()))
                && (query_lower.is_empty()
                    || channel.name.to_lowercase().contains(&query_lower))
        })
        .map(|(index, _)| index)
        .collect()
}

fn iptv_panel_ui(
    ui: &mut egui::Ui,
    plugins: &mut PluginUi,
    base_url: &str,
    images: &mut ImageCache,
    cmd_tx: &UnboundedSender<UiCommand>,
    max_height: f32,
    generation: u64,
) {
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let panel_w = ui.available_width();
    let origin_x = ui.cursor().min.x;
    let panel_top = ui.cursor().min.y;
    let iptv = &mut plugins.iptv;
    let mut action: Option<IptvAction> = None;

    let mut groups: Vec<String> = Vec::new();
    for channel in &iptv.channels {
        if !channel.group.is_empty() && !groups.contains(&channel.group) {
            groups.push(channel.group.clone());
        }
    }
    groups.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    let total = iptv.channels.len();
    let initial_filtered = filtered_channel_indices(
        &iptv.channels,
        iptv.group.as_deref(),
        &iptv.query,
    );

    // ------------------------------------------------------------------ head
    let (head_rect, _) = ui.allocate_exact_size(vec2(panel_w, 46.0), Sense::hover());
    let head_center_y = head_rect.top() + 12.0 + 12.0;
    let channels_galley = layout_line_spaced(
        ui,
        tr!("KANALER", "CHANNELS"),
        12.0,
        IPTV_MUTED_TEXT,
        0.72,
    );
    paint_galley_aligned(
        ui.painter(),
        pos2(head_rect.left() + 14.0, head_center_y),
        Align2::LEFT_CENTER,
        channels_galley,
        IPTV_MUTED_TEXT,
    );
    let reload_rect = Rect::from_min_size(
        pos2(head_rect.right() - 14.0 - 24.0, head_rect.top() + 12.0),
        vec2(24.0, 24.0),
    );
    let reload_enabled = !iptv.loading;
    let reload_id = ui.make_persistent_id("iptv_reload");
    let reload_resp = ui.interact(
        reload_rect,
        reload_id,
        if reload_enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let reload_hovered = reload_enabled && reload_resp.hovered();
    if reload_hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(reload_rect, 6.0, white_a(20));
    } else if !reload_enabled && reload_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
    let reload_color = if reload_enabled {
        IPTV_TEXT
    } else {
        with_opacity(IPTV_TEXT, 128)
    };
    icon_refresh(ui.painter(), reload_rect.center(), 16.0, reload_color);
    let reload_resp = reload_resp.on_hover_text(tr!(
        "Genindlæs playlisten",
        "Reload the playlist"
    ));
    if reload_enabled && reload_resp.clicked() {
        action = Some(IptvAction::Reload);
    }
    let count_right = reload_rect.left() - 8.0;
    if iptv.loading {
        paint_spinner(
            ui,
            pos2(count_right - 7.0, head_center_y),
            12.0,
            IPTV_MUTED_TEXT,
        );
    } else {
        let count_text = tr_fmt!(
            "{} af {}",
            "{} of {}",
            initial_filtered.len(),
            total
        );
        paint_simple_text(
            ui,
            pos2(count_right, head_center_y),
            Align2::RIGHT_CENTER,
            &count_text,
            11.0,
            IPTV_MUTED_TEXT,
            false,
        );
    }
    let _ = reload_id;

    // --------------------------------------------------------------- on air
    let on_air = iptv.stream_active || iptv.stream_starting;
    let starting = iptv.stream_starting && !iptv.stream_active;
    if on_air {
        let card_rect = Rect::from_min_size(
            pos2(origin_x + 14.0, ui.cursor().min.y),
            vec2((panel_w - 28.0).max(80.0), 62.0),
        );
        let _ = ui.allocate_exact_size(vec2(panel_w, 62.0 + 10.0), Sense::hover());
        ui.painter().rect_filled(card_rect, 8.0, IPTV_MUTED_BG);
        ui.painter().rect_stroke(
            card_rect,
            8.0,
            Stroke::new(1.0_f32, white_a(26)),
            StrokeKind::Inside,
        );
        let inner = card_rect.shrink(9.0);
        let art_rect = Rect::from_min_size(inner.min, vec2(44.0, 44.0));
        if let Some(logo) = iptv.channel_logo.as_deref() {
            let url = resolve_url(base_url, logo);
            if let Some(tex) = images.texture(ui.ctx(), cmd_tx, &url) {
                paint_contain_rounded(
                    ui.ctx(),
                    ui.painter(),
                    art_rect,
                    0.0,
                    6.0,
                    tex,
                    IPTV_BG,
                    Color32::WHITE,
                );
            } else {
                ui.painter().rect_filled(art_rect, 6.0, IPTV_BG);
            }
        } else {
            ui.painter().rect_filled(art_rect, 6.0, IPTV_BG);
            icon_tv(ui.painter(), art_rect.center(), 20.0, IPTV_MUTED_TEXT);
        }
        // stop button (shadcn outline sm: h-8 px-3 text-sm rounded-md)
        let stop_galley = layout_line(ui, tr!("Stop", "Stop"), 14.0, IPTV_TEXT, false);
        let stop_w = stop_galley.size().x + 24.0;
        let stop_rect = Rect::from_min_size(
            pos2(inner.right() - stop_w, inner.center().y - 16.0),
            vec2(stop_w, 32.0),
        );
        let can_stop = !iptv.busy;
        let stop_id = ui.make_persistent_id("iptv_onair_stop");
        let stop_resp = ui.interact(
            stop_rect,
            stop_id,
            if can_stop {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let stop_hovered = can_stop && stop_resp.hovered();
        if stop_hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if !can_stop && stop_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        }
        let stop_bg = if !can_stop {
            white_a(6)
        } else if stop_hovered {
            white_a(20)
        } else {
            white_a(12)
        };
        let stop_border = if can_stop {
            white_a(38)
        } else {
            white_a(20)
        };
        ui.painter().rect_filled(stop_rect, 6.0, stop_bg);
        ui.painter().rect_stroke(
            stop_rect,
            6.0,
            Stroke::new(1.0_f32, stop_border),
            StrokeKind::Inside,
        );
        let stop_text_color = if can_stop {
            IPTV_TEXT
        } else {
            with_opacity(IPTV_TEXT, 128)
        };
        paint_galley_aligned(
            ui.painter(),
            stop_rect.center(),
            Align2::CENTER_CENTER,
            stop_galley,
            stop_text_color,
        );
        let stop_resp =
            stop_resp.on_hover_text(tr!("Stop streamingen", "Stop the stream"));
        if can_stop && stop_resp.clicked() {
            action = Some(IptvAction::Stop);
        }
        let text_x = art_rect.right() + 10.0;
        let text_w = (stop_rect.left() - 10.0 - text_x).max(40.0);
        let label_text = if starting {
            tr!("STARTER", "STARTING")
        } else {
            tr!("PÅ LUFTEN", "ON AIR")
        };
        let label_galley = layout_line_spaced(ui, label_text, 10.0, IPTV_MUTED_TEXT, 1.0);
        let name_text = iptv.channel_name.as_deref().unwrap_or("IPTV");
        let name_galley = layout_clamped(ui, name_text, text_w, 13.0, IPTV_TEXT, true, 2);
        let label_row_h = label_galley.size().y.max(7.0);
        let total_h = label_row_h + 2.0 + name_galley.size().y;
        let text_top = inner.center().y - total_h * 0.5;
        let label_center_y = text_top + label_row_h * 0.5;
        let t = ui.input(|i| i.time) as f32;
        let pulse = 0.65 + 0.35 * ((t * std::f32::consts::TAU / 1.8).sin() * 0.5 + 0.5);
        let dot_color = with_opacity(IPTV_DOT, (pulse * 255.0).round() as u8);
        ui.painter()
            .circle_filled(pos2(text_x + 3.5, label_center_y), 3.5, dot_color);
        paint_galley_aligned(
            ui.painter(),
            pos2(text_x + 7.0 + 6.0, label_center_y),
            Align2::LEFT_CENTER,
            label_galley,
            IPTV_MUTED_TEXT,
        );
        paint_galley_at(
            ui.painter(),
            pos2(text_x, text_top + label_row_h + 2.0),
            name_galley,
            IPTV_TEXT,
        );
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(90));
    }

    // --------------------------------------------------------------- filters
    let (filters_rect, _) = ui.allocate_exact_size(vec2(panel_w, 46.0), Sense::hover());
    let filters_left = filters_rect.left() + 14.0;
    let filters_content_w = (panel_w - 28.0).max(120.0);
    let filter_input_id = ui.make_persistent_id("iptv_filter_input");
    let filter_field_id = ui.make_persistent_id("iptv_filter_field");
    let select_id = ui.make_persistent_id("iptv_group_trigger");
    let select_value = iptv
        .group
        .clone()
        .unwrap_or_else(|| tr!("Alle grupper", "All groups").to_string());
    let max_select_w = filters_content_w * 0.44;
    let natural_value_galley = layout_line(ui, &select_value, 14.0, IPTV_TEXT, false);
    let natural_select_w = 12.0 + natural_value_galley.size().x + 8.0 + 16.0 + 12.0;
    let select_w = natural_select_w.min(max_select_w).max(48.0);
    let input_w = (filters_content_w - 8.0 - select_w).max(60.0);
    let input_rect = Rect::from_min_size(
        pos2(filters_left, filters_rect.top()),
        vec2(input_w, 36.0),
    );
    let trigger_rect = Rect::from_min_size(
        pos2(input_rect.right() + 8.0, filters_rect.top() + 2.0),
        vec2(select_w, 32.0),
    );

    // filter input
    let field_resp = ui.interact(input_rect, filter_field_id, Sense::click());
    if field_resp.clicked() {
        ui.memory_mut(|m| m.request_focus(filter_input_id));
    }
    let input_focused = ui.memory(|m| m.has_focus(filter_input_id));
    let input_hovered = field_resp.hovered();
    if input_hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }
    let input_bg = if input_hovered || input_focused {
        white_a(12)
    } else {
        white_a(10)
    };
    ui.painter().rect_filled(input_rect, 6.0, input_bg);
    if input_focused {
        ui.painter().rect_stroke(
            input_rect.expand(1.5),
            7.5,
            Stroke::new(2.0_f32, with_opacity(IPTV_RING, 110)),
            StrokeKind::Outside,
        );
    }
    ui.painter().rect_stroke(
        input_rect,
        6.0,
        Stroke::new(
            1.0_f32,
            if input_focused { IPTV_RING } else { white_a(38) },
        ),
        StrokeKind::Inside,
    );
    let filter_edit_rect = Rect::from_min_size(
        pos2(input_rect.left() + 12.0, input_rect.center().y - 11.0),
        vec2((input_rect.width() - 24.0).max(20.0), 22.0),
    );
    let filter_placeholder = tr!("Filtrér kanaler", "Filter channels");
    let edit_resp = ui.put(
        filter_edit_rect,
        egui::TextEdit::singleline(&mut iptv.query)
            .id(filter_input_id)
            .frame(egui::Frame::NONE)
            .margin(Margin::same(0))
            .font(FontId::proportional(14.0))
            .text_color(IPTV_TEXT)
            .hint_text(RichText::new(filter_placeholder).size(14.0).color(IPTV_MUTED_TEXT))
            .vertical_align(egui::Align::Center)
            .desired_width(filter_edit_rect.width()),
    );
    if edit_resp.changed() {
        ui.ctx().request_repaint();
    }

    // group select trigger
    let trigger_resp = ui.interact(trigger_rect, select_id, Sense::click());
    let trigger_hovered = trigger_resp.hovered();
    if trigger_hovered || iptv.group_menu_open {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let trigger_bg = if iptv.group_menu_open {
        white_a(20)
    } else if trigger_hovered {
        white_a(20)
    } else {
        white_a(12)
    };
    ui.painter().rect_filled(trigger_rect, 6.0, trigger_bg);
    ui.painter().rect_stroke(
        trigger_rect,
        6.0,
        Stroke::new(
            1.0_f32,
            if iptv.group_menu_open {
                IPTV_RING
            } else {
                white_a(38)
            },
        ),
        StrokeKind::Inside,
    );
    let trigger_text_w = (trigger_rect.width() - 48.0).max(10.0);
    let trigger_value = layout_clamped(ui, &select_value, trigger_text_w, 14.0, IPTV_TEXT, false, 1);
    paint_galley_aligned(
        ui.painter(),
        pos2(trigger_rect.left() + 12.0, trigger_rect.center().y),
        Align2::LEFT_CENTER,
        trigger_value,
        IPTV_TEXT,
    );
    icon_chevron_down(
        ui.painter(),
        pos2(trigger_rect.right() - 12.0 - 8.0, trigger_rect.center().y),
        16.0,
        Color32::from_rgba_premultiplied(82, 82, 82, 128),
    );
    let mut group_menu_toggled = false;
    if trigger_resp.clicked() {
        iptv.group_menu_open = !iptv.group_menu_open;
        group_menu_toggled = true;
    }

    // group menu (rendered in flow below the filters so it stays inside the popup)
    if iptv.group_menu_open {
        let options_all = tr!("Alle grupper", "All groups").to_string();
        let mut options: Vec<(Option<String>, String)> = Vec::with_capacity(groups.len() + 1);
        options.push((None, options_all.clone()));
        for group in &groups {
            options.push((Some(group.clone()), group.clone()));
        }
        let longest = options
            .iter()
            .map(|(_, label)| layout_line(ui, label, 14.0, IPTV_TEXT, false).size().x)
            .fold(0.0_f32, f32::max);
        let menu_w = (longest + 8.0 + 32.0 + 8.0 + 4.0) // padding + text + pr-8 + check area
            .max(128.0)
            .max(trigger_rect.width())
            .min((panel_w - 28.0).max(120.0));
        let mut menu_x = trigger_rect.center().x - menu_w * 0.5;
        menu_x = menu_x.clamp(
            origin_x + 14.0,
            (origin_x + panel_w - 14.0 - menu_w).max(origin_x + 14.0),
        );
        let menu_top = ui.cursor().min.y + 2.0;
        let items_h = options.len() as f32 * 32.0;
        let viewport_h = items_h.min(240.0);
        let menu_h = viewport_h + 8.0;
        let menu_rect = Rect::from_min_size(pos2(menu_x, menu_top), vec2(menu_w, menu_h));
        ui.painter().rect_filled(menu_rect, 6.0, IPTV_BG);
        ui.painter().rect_stroke(
            menu_rect,
            6.0,
            Stroke::new(1.0_f32, white_a(26)),
            StrokeKind::Inside,
        );
        let inner_rect = menu_rect.shrink(4.0);
        let mut selected: Option<Option<String>> = None;
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(inner_rect),
            |ui| {
                ui.set_width(inner_rect.width());
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                apply_scroll_style(ui, white_a(26), white_a(40));
                egui::ScrollArea::vertical()
                    .id_salt("iptv_group_menu_scroll")
                    .max_height(viewport_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for (value, label) in &options {
                            let (item_rect, item_resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), 32.0),
                                Sense::click(),
                            );
                            if item_resp.hovered() {
                                ui.painter().rect_filled(item_rect, 4.0, IPTV_MUTED_BG);
                            }
                            paint_simple_text(
                                ui,
                                pos2(item_rect.left() + 8.0, item_rect.center().y),
                                Align2::LEFT_CENTER,
                                label,
                                14.0,
                                IPTV_TEXT,
                                false,
                            );
                            let is_selected = iptv.group.as_deref() == value.as_deref();
                            if is_selected {
                                icon_check(
                                    ui.painter(),
                                    pos2(item_rect.right() - 8.0 - 8.0, item_rect.center().y),
                                    16.0,
                                    IPTV_TEXT,
                                );
                            }
                            if item_resp.clicked() {
                                selected = Some(value.clone());
                            }
                        }
                    });
            },
        );
        ui.add_space(4.0);
        if let Some(value) = selected {
            iptv.group = value;
            iptv.group_menu_open = false;
            ui.ctx().request_repaint();
        }
        let clicked = ui.input(|i| i.pointer.any_click());
        if iptv.group_menu_open && clicked && !group_menu_toggled {
            let pointer_pos = ui.input(|i| i.pointer.interact_pos());
            let inside_menu = pointer_pos.is_some_and(|pos| menu_rect.contains(pos));
            let inside_trigger = pointer_pos.is_some_and(|pos| trigger_rect.contains(pos));
            if !inside_menu && !inside_trigger {
                iptv.group_menu_open = false;
            }
        }
    }
    // Recompute the filtered list after filter/menu interactions so the grid
    // reflects selection and typing in the same frame.
    let filtered_idx =
        filtered_channel_indices(&iptv.channels, iptv.group.as_deref(), &iptv.query);

    // --------------------------------------------------------- alerts / note
    let alert_text = if !iptv.list_error.is_empty() {
        Some(iptv.list_error.clone())
    } else if !iptv.error.is_empty() {
        Some(iptv.error.clone())
    } else {
        None
    };
    if let Some(error) = alert_text {
        let alert_x = origin_x + 14.0;
        let alert_w = (panel_w - 28.0).max(80.0);
        let text_w = (alert_w - 32.0 - 2.0).max(40.0);
        let galley = layout_wrapped(ui, &error, text_w, 14.0, with_opacity(IPTV_DESTRUCTIVE, 230), false);
        let alert_h = galley.size().y + 24.0 + 2.0;
        let (row_rect, _) = ui.allocate_exact_size(vec2(panel_w, alert_h + 10.0), Sense::hover());
        let alert_rect = Rect::from_min_size(pos2(alert_x, row_rect.top()), vec2(alert_w, alert_h));
        ui.painter().rect_filled(alert_rect, 8.0, IPTV_BG);
        ui.painter().rect_stroke(
            alert_rect,
            8.0,
            Stroke::new(1.0_f32, IPTV_DESTRUCTIVE),
            StrokeKind::Inside,
        );
        paint_galley_at(
            ui.painter(),
            pos2(alert_rect.left() + 16.0, alert_rect.top() + 12.0),
            galley,
            IPTV_DESTRUCTIVE,
        );
    }

    let grid_top = ui.cursor().min.y;
    let remaining_h = (max_height - (grid_top - panel_top)).max(80.0);

    if filtered_idx.is_empty() {
        let note_text = if iptv.loading && iptv.channels.is_empty() {
            tr!("Henter playlisten...", "Loading the playlist...")
        } else if !iptv.list_error.is_empty() {
            tr!("Ingen kanaler at vise.", "No channels to show.")
        } else {
            tr!("Intet matcher det filter.", "Nothing matches that filter.")
        };
        let galley = layout_wrapped(
            ui,
            note_text,
            (panel_w - 28.0).max(40.0),
            12.0,
            IPTV_NOTE,
            false,
        );
        let h = galley.size().y + 12.0;
        let (row_rect, _) = ui.allocate_exact_size(vec2(panel_w, h), Sense::hover());
        paint_galley_at(
            ui.painter(),
            pos2(row_rect.left() + 14.0, row_rect.top()),
            galley,
            IPTV_NOTE,
        );
    } else {
        let can_play = !iptv.busy && !on_air;
        let grid_outer_w = (panel_w - 28.0).max(120.0);
        let on_air_name = iptv.channel_name.clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(14.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.set_width(grid_outer_w);
                apply_scroll_style(ui, white_a(26), white_a(42));
                egui::ScrollArea::vertical()
                    .id_salt("iptv_channel_scroll")
                    .max_height(remaining_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let grid_w = ui.available_width();
                        let cols = (((grid_w + 8.0) / (104.0 + 8.0)).floor() as usize).max(1);
                        let tile_w =
                            (grid_w - 8.0 * (cols.saturating_sub(1) as f32)) / cols as f32;
                        let content_w = (tile_w - 14.0).max(20.0);
                        let thumb_h = content_w * 10.0 / 16.0;
                        let mut idx = 0usize;
                        while idx < filtered_idx.len() {
                            let row_end = (idx + cols).min(filtered_idx.len());
                            let row_items: Vec<&IptvChannel> = filtered_idx[idx..row_end]
                                .iter()
                                .map(|&ci| &iptv.channels[ci])
                                .collect();
                            let mut layouts: Vec<(TextGalley, Option<TextGalley>)> =
                                Vec::with_capacity(row_items.len());
                            let mut row_h = 0.0_f32;
                            for channel in &row_items {
                                let name_galley = layout_clamped(
                                    ui,
                                    &channel.name,
                                    content_w,
                                    11.5,
                                    IPTV_TEXT,
                                    false,
                                    2,
                                );
                                let group_galley = if channel.group.is_empty() {
                                    None
                                } else {
                                    Some(layout_clamped(
                                        ui,
                                        &channel.group,
                                        content_w,
                                        10.0,
                                        IPTV_MUTED_TEXT,
                                        false,
                                        1,
                                    ))
                                };
                                let mut h = 14.0 + thumb_h + 6.0 + name_galley.size().y;
                                if let Some(group) = &group_galley {
                                    h += 6.0 + group.size().y;
                                }
                                row_h = row_h.max(h);
                                layouts.push((name_galley, group_galley));
                            }
                            let (row_rect, _) =
                                ui.allocate_exact_size(vec2(grid_w, row_h), Sense::hover());
                            if ui.is_rect_visible(row_rect) {
                                for (col, channel) in row_items.iter().enumerate() {
                                    let (name_galley, group_galley) = &layouts[col];
                                    let tile_rect = Rect::from_min_size(
                                        pos2(
                                            row_rect.left()
                                                + col as f32 * (tile_w + 8.0),
                                            row_rect.top(),
                                        ),
                                        vec2(tile_w, row_h),
                                    );
                                    let is_on_air = on_air
                                        && on_air_name.as_deref()
                                            == Some(channel.name.as_str());
                                    let disabled = !can_play;
                                    let tile_id =
                                        ui.id().with(("iptv_tile", channel.id));
                                    let tile_resp = ui.interact(
                                        tile_rect,
                                        tile_id,
                                        if disabled {
                                            Sense::hover()
                                        } else {
                                            Sense::click()
                                        },
                                    );
                                    let hovered = !disabled && tile_resp.hovered();
                                    if hovered {
                                        ui.ctx()
                                            .set_cursor_icon(egui::CursorIcon::PointingHand);
                                    } else if disabled && tile_resp.hovered() {
                                        ui.ctx()
                                            .set_cursor_icon(egui::CursorIcon::NotAllowed);
                                    }
                                    let draw_rect = if hovered {
                                        tile_rect.translate(vec2(0.0, -1.0))
                                    } else {
                                        tile_rect
                                    };
                                    let dim = |c: Color32| -> Color32 {
                                        if disabled {
                                            blend_color(IPTV_BG, c, 0.5)
                                        } else {
                                            c
                                        }
                                    };
                                    let border_col = if is_on_air {
                                        dim(IPTV_DESTRUCTIVE)
                                    } else if hovered {
                                        IPTV_RING
                                    } else if disabled {
                                        white_a(13)
                                    } else {
                                        white_a(26)
                                    };
                                    ui.painter().rect_filled(draw_rect, 8.0, dim(IPTV_BG));
                                    ui.painter().rect_stroke(
                                        draw_rect,
                                        8.0,
                                        Stroke::new(1.0_f32, border_col),
                                        StrokeKind::Inside,
                                    );
                                    let thumb_rect = Rect::from_min_size(
                                        pos2(draw_rect.left() + 7.0, draw_rect.top() + 7.0),
                                        vec2(content_w, thumb_h),
                                    );
                                    let thumb_bg = dim(IPTV_MUTED_BG);
                                    let tint = if disabled {
                                        Color32::from_white_alpha(128)
                                    } else {
                                        Color32::WHITE
                                    };
                                    if let Some(logo) = channel.logo.as_deref() {
                                        let url = resolve_url(base_url, logo);
                                        if let Some(tex) =
                                            images.texture(ui.ctx(), cmd_tx, &url)
                                        {
                                            paint_contain_rounded(
                                                ui.ctx(),
                                                ui.painter(),
                                                thumb_rect,
                                                6.0,
                                                5.0,
                                                tex,
                                                thumb_bg,
                                                tint,
                                            );
                                        } else {
                                            ui.painter().rect_filled(
                                                thumb_rect,
                                                5.0,
                                                thumb_bg,
                                            );
                                        }
                                    } else {
                                        ui.painter()
                                            .rect_filled(thumb_rect, 5.0, thumb_bg);
                                        icon_tv(
                                            ui.painter(),
                                            thumb_rect.center(),
                                            22.0,
                                            dim(IPTV_MUTED_TEXT),
                                        );
                                    }
                                    let content_left = draw_rect.left() + 7.0;
                                    let name_y = draw_rect.top() + 7.0 + thumb_h + 6.0;
                                    paint_galley_at(
                                        ui.painter(),
                                        pos2(content_left, name_y),
                                        name_galley.clone(),
                                        dim(IPTV_TEXT),
                                    );
                                    if let Some(group) = group_galley {
                                        paint_galley_at(
                                            ui.painter(),
                                            pos2(
                                                content_left,
                                                name_y + name_galley.size().y + 6.0,
                                            ),
                                            group.clone(),
                                            dim(IPTV_MUTED_TEXT),
                                        );
                                    }
                                    let tile_resp =
                                        tile_resp.on_hover_text(channel.name.as_str());
                                    if !disabled && tile_resp.clicked() {
                                        action = Some(IptvAction::Play(channel.id));
                                    }
                                }
                            }
                            idx = row_end;
                            if idx < filtered_idx.len() {
                                ui.add_space(8.0);
                            }
                        }
                        ui.add_space(12.0);
                    });
            });
        });
    }

    if let Some(action) = action {
        match action {
            IptvAction::Reload => {
                if !iptv.loading {
                    iptv.loading = true;
                    iptv.list_error.clear();
                    send_action(
                        cmd_tx,
                        generation,
                        IPTV_PLUGIN,
                        "getChannels",
                        json!({ "refresh": true }),
                    );
                }
            }
            IptvAction::Stop => {
                iptv.busy = true;
                send_action(cmd_tx, generation, IPTV_PLUGIN, "stopStream", json!({}));
            }
            IptvAction::Play(id) => {
                iptv.busy = true;
                iptv.error.clear();
                send_action(
                    cmd_tx,
                    generation,
                    IPTV_PLUGIN,
                    "playChannel",
                    json!({ "id": id }),
                );
            }
        }
    }
}
