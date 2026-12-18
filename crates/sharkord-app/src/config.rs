use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Client-side preferences (the browser client keeps these in localStorage).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    // Devices
    pub microphone_id: String,
    pub playback_id: String,
    pub webcam_id: String,
    pub noise_suppression: String,
    pub echo_cancellation: bool,
    pub auto_gain_control: bool,
    pub noise_gate_enabled: bool,
    pub noise_gate_threshold_db: i32,
    pub mirror_own_video: bool,
    pub simulcast_enabled: bool,
    pub hardware_acceleration: bool,
    /// Selected graphics adapter name; empty means let Windows choose.
    #[serde(default)]
    pub gpu_name: String,
    pub share_system_audio: bool,
    pub webcam_width: u32,
    pub webcam_height: u32,
    pub webcam_fps: u32,
    // Screen share
    pub screen_width: u32,
    pub screen_height: u32,
    pub screen_fps: u32,
    pub screen_bitrate_kbps: u32,
    pub screen_codec: String,
    pub screen_cursor: String,
    pub screen_optimize: String,
    // Hotkeys
    pub hotkeys_enabled: bool,
    pub hotkey_toggle_mic: String,
    pub hotkey_toggle_sound: String,
    pub hotkey_push_to_talk: String,
    // Notifications
    pub notify_all_messages: bool,
    pub notify_mentions_only: bool,
    pub notify_dms: bool,
    pub notify_replies: bool,
    pub notify_plugins: bool,
    pub notification_sounds: bool,
    pub message_sent_sound: bool,
    // Others
    pub auto_join_last_channel: bool,
    pub voice_chat_follows_voice: bool,
    pub close_voice_chat_on_leave: bool,
    pub freeze_animated_avatars: bool,
    pub auto_load_youtube_embeds: bool,
    pub always_show_all_embeds: bool,
    pub disable_embeds: bool,
    pub convert_ascii_emoji: bool,
    pub pause_new_streams_by_default: bool,
    pub mute_stream_audio_by_default: bool,
    pub start_on_channel_list: bool,
    pub language: String,
    // Remembered last channel / voice channel.
    pub last_channel_id: Option<i64>,
    pub last_voice_channel_id: Option<i64>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            microphone_id: String::new(),
            playback_id: String::new(),
            webcam_id: String::new(),
            noise_suppression: "standard".to_string(),
            echo_cancellation: true,
            auto_gain_control: true,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45,
            mirror_own_video: true,
            simulcast_enabled: false,
            hardware_acceleration: true,
            gpu_name: String::new(),
            share_system_audio: true,
            webcam_width: 1280,
            webcam_height: 720,
            webcam_fps: 30,
            screen_width: 1920,
            screen_height: 1080,
            screen_fps: 30,
            screen_bitrate_kbps: 4500,
            screen_codec: "h264".to_string(),
            screen_cursor: "always".to_string(),
            screen_optimize: "detail".to_string(),
            hotkeys_enabled: false,
            hotkey_toggle_mic: String::new(),
            hotkey_toggle_sound: String::new(),
            hotkey_push_to_talk: String::new(),
            notify_all_messages: false,
            notify_mentions_only: true,
            notify_dms: true,
            notify_replies: true,
            notify_plugins: true,
            notification_sounds: true,
            message_sent_sound: false,
            auto_join_last_channel: false,
            voice_chat_follows_voice: true,
            close_voice_chat_on_leave: false,
            freeze_animated_avatars: false,
            auto_load_youtube_embeds: true,
            always_show_all_embeds: false,
            disable_embeds: false,
            convert_ascii_emoji: true,
            pause_new_streams_by_default: false,
            mute_stream_audio_by_default: false,
            start_on_channel_list: false,
            language: "en".to_string(),
            last_channel_id: None,
            last_voice_channel_id: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredConfig {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub identity: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub prefs: Prefs,
}

fn config_path() -> PathBuf {
    let dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("sharkord-rust").join("config.json")
}

pub fn load() -> StoredConfig {
    let mut cfg: StoredConfig = std::fs::read_to_string(config_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let codec = cfg.prefs.screen_codec.trim().to_ascii_lowercase();
    cfg.prefs.screen_codec = if codec == "av1" {
        "av1".to_string()
    } else {
        "h264".to_string()
    };
    cfg
}

pub fn save(config: &StoredConfig) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(config) {
        let _ = std::fs::write(path, text);
    }
}
