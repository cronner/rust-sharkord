use std::collections::HashMap;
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
    /// Lower the video bitrate automatically when the viewers' network cannot
    /// carry the chosen quality. On by default.
    pub adaptive_bitrate: bool,
    /// Bitrate for the microphone Opus encoder, in kbit/s (one of
    /// `AUDIO_BITRATES_KBPS`). 128 is the default.
    pub microphone_bitrate_kbps: u32,
    /// Send the microphone as stereo (two channels). Off by default; only
    /// useful for a stereo source such as a mixer or a two-channel interface.
    pub stereo_input: bool,
    /// Bitrate for the Opus encoder used for shared screen sound, in kbit/s.
    pub screen_audio_bitrate_kbps: u32,
    /// What to lower first when the viewers' bandwidth is low: `"auto"`,
    /// `"balanced"`, `"framerate"` (keep fps, lower resolution) or
    /// `"resolution"` (keep resolution, lower fps). Only used together with
    /// `adaptive_bitrate`.
    pub screen_degradation: String,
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
    /// Internal: old default configs were migrated to notify every message.
    #[serde(default)]
    pub notify_all_migrated: bool,
    pub message_sent_sound: bool,
    /// Play a short local tone when muting or unmuting the microphone.
    pub mute_sounds: bool,
    // Others
    pub auto_join_last_channel: bool,
    pub voice_chat_follows_voice: bool,
    pub close_voice_chat_on_leave: bool,
    // Voice call header options (the top icons of the web client).
    pub hide_non_video_participants: bool,
    pub display_user_banners: bool,
    pub always_show_voice_controls: bool,
    pub hide_own_screen_share: bool,
    /// Per-user playback gain (0.0-2.0), keyed by user id as text.
    pub user_volumes: HashMap<String, f32>,
    pub freeze_animated_avatars: bool,
    pub auto_load_youtube_embeds: bool,
    pub always_show_all_embeds: bool,
    pub disable_embeds: bool,
    pub convert_ascii_emoji: bool,
    pub pause_new_streams_by_default: bool,
    pub mute_stream_audio_by_default: bool,
    pub start_on_channel_list: bool,
    // System tray and Windows startup
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub start_with_windows: bool,
    pub language: String,
    /// True once the user picked a language in settings. Older builds stored
    /// `"en"` as a default although the UI was always Danish; without this
    /// flag that old value is reset to Danish on load.
    pub language_explicit: bool,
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
            adaptive_bitrate: true,
            microphone_bitrate_kbps: 128,
            stereo_input: false,
            screen_audio_bitrate_kbps: 128,
            screen_degradation: "auto".to_string(),
            hotkeys_enabled: false,
            hotkey_toggle_mic: String::new(),
            hotkey_toggle_sound: String::new(),
            hotkey_push_to_talk: String::new(),
            notify_all_messages: true,
            notify_mentions_only: true,
            notify_dms: true,
            notify_replies: true,
            notify_plugins: true,
            notification_sounds: true,
            notify_all_migrated: false,
            message_sent_sound: false,
            mute_sounds: true,
            auto_join_last_channel: false,
            voice_chat_follows_voice: true,
            close_voice_chat_on_leave: false,
            hide_non_video_participants: false,
            display_user_banners: true,
            always_show_voice_controls: true,
            hide_own_screen_share: false,
            user_volumes: HashMap::new(),
            freeze_animated_avatars: false,
            auto_load_youtube_embeds: true,
            always_show_all_embeds: false,
            disable_embeds: false,
            convert_ascii_emoji: true,
            pause_new_streams_by_default: false,
            mute_stream_audio_by_default: false,
            start_on_channel_list: false,
            minimize_to_tray: true,
            close_to_tray: true,
            start_with_windows: false,
            language: "da".to_string(),
            language_explicit: false,
            last_channel_id: None,
            last_voice_channel_id: None,
        }
    }
}

/// Bitrates in kbit/s offered for voice audio (microphone and screen sound),
/// the same choices as the web client.
pub const AUDIO_BITRATES_KBPS: [u32; 6] = [64, 96, 128, 192, 256, 320];

/// Clamp a stored audio bitrate to the nearest choice in `AUDIO_BITRATES_KBPS`.
pub fn audio_bitrate_kbps(value: u32) -> u32 {
    AUDIO_BITRATES_KBPS
        .iter()
        .copied()
        .min_by_key(|k| k.abs_diff(value))
        .unwrap_or(128)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredConfig {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub identity: String,
    /// Login token for `base_url`; only written protected (see `token_protected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// Normalized server URL that the saved token belongs to.
    #[serde(default)]
    pub token_base_url: String,
    /// The saved token encrypted for the current Windows user (DPAPI), as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_protected: Option<String>,
    #[serde(default)]
    pub prefs: Prefs,
}

/// App data folder: `%APPDATA%\sharkord-rust` (or `$HOME/sharkord-rust`).
/// Holds the config and the disk cache, so both survive restarts and temp
/// cleanups.
pub(crate) fn app_data_dir() -> PathBuf {
    let dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("sharkord-rust")
}

fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for pair in bytes.as_chunks::<2>().0 {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

/// Encrypt a token for the current Windows user with DPAPI, so another user
/// on the same computer cannot read it from config.json.
#[cfg(windows)]
fn protect_token(token: &str) -> Option<String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
    };
    // SAFETY: `bytes` points to the token bytes and stays alive for the call;
    // DPAPI allocates `output.pbData` with LocalAlloc, the slice spans exactly
    // `cbData` bytes, and the buffer is freed with LocalFree.
    unsafe {
        let bytes = token.as_bytes();
        let input = CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        if output.pbData.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let hex = hex_encode(slice);
        let _ = LocalFree(HLOCAL(output.pbData as *mut core::ffi::c_void));
        Some(hex)
    }
}

#[cfg(windows)]
fn unprotect_token(hex: &str) -> Option<String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN,
    };
    let raw = hex_decode(hex)?;
    if raw.is_empty() {
        return None;
    }
    // SAFETY: `raw` is non-empty and alive for the call; DPAPI allocates
    // `output.pbData`, the slice spans `cbData` bytes only when the pointer is
    // non-null, and the buffer is freed with LocalFree.
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: raw.len() as u32,
            pbData: raw.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        if output.pbData.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let text = String::from_utf8(slice.to_vec()).ok();
        let _ = LocalFree(HLOCAL(output.pbData as *mut core::ffi::c_void));
        text
    }
}

#[cfg(not(windows))]
fn protect_token(_token: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
fn unprotect_token(_hex: &str) -> Option<String> {
    None
}

pub fn load() -> StoredConfig {
    let mut cfg: StoredConfig = std::fs::read_to_string(config_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    if cfg.token.as_deref().is_none_or(|t| t.is_empty()) {
        if let Some(protected) = cfg.token_protected.as_deref() {
            cfg.token = unprotect_token(protected);
        }
    }
    if cfg.token.as_deref().is_some_and(|t| !t.is_empty()) {
        // Legacy configs had a plaintext token without a bound server URL.
        // Bind it to the stored URL and migrate it to protected storage now.
        if cfg.token_base_url.is_empty() && !cfg.base_url.is_empty() {
            cfg.token_base_url = cfg.base_url.trim().to_string();
        }
        if cfg.token_protected.is_none() {
            save(&cfg);
        }
    }
    let codec = cfg.prefs.screen_codec.trim().to_ascii_lowercase();
    cfg.prefs.screen_codec = if codec == "av1" {
        "av1".to_string()
    } else {
        "h264".to_string()
    };
    // The first tray build saved the old defaults (all off, mentions on).
    // Turn on all-message notifications once for those configs only; an
    // explicit later choice is kept because the marker is saved with it.
    if !cfg.prefs.notify_all_migrated {
        if !cfg.prefs.notify_all_messages
            && cfg.prefs.notify_mentions_only
            && cfg.prefs.notify_dms
            && cfg.prefs.notify_replies
            && cfg.prefs.notify_plugins
        {
            cfg.prefs.notify_all_messages = true;
        }
        cfg.prefs.notify_all_migrated = true;
    }
    normalize_language(&mut cfg.prefs);
    cfg
}

/// Keep only the two supported UI languages and make Danish the default.
fn normalize_language(prefs: &mut Prefs) {
    if prefs.language_explicit && prefs.language.eq_ignore_ascii_case("en") {
        prefs.language = "en".to_string();
    } else {
        prefs.language = "da".to_string();
    }
}

/// Prepare the token fields for disk. The token is only kept when it could be
/// protected; if protection fails it is dropped instead of written in clear text.
fn seal_token(out: &mut StoredConfig, token: Option<&str>, protected: Option<String>) {
    match token.filter(|t| !t.is_empty()) {
        Some(_) => {
            out.token = None;
            out.token_protected = protected;
        }
        None => {
            out.token = None;
            out.token_protected = None;
        }
    }
}

pub fn save(config: &StoredConfig) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut out = config.clone();
    out.prefs.notify_all_migrated = true;
    let token = config.token.as_deref().filter(|t| !t.is_empty());
    let protected = token.and_then(protect_token);
    seal_token(&mut out, token, protected);
    let Ok(text) = serde_json::to_string_pretty(&out) else {
        return;
    };
    // Write to a temporary file first so a crash cannot leave a half config.
    let tmp = path.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, text) {
        eprintln!("sharkord: kunne ikke skrive {}: {e}", tmp.display());
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    // On Windows, rename replaces an existing file (MOVEFILE_REPLACE_EXISTING),
    // so the old config is never removed before the new one is in place.
    if let Err(e) = std::fs::rename(&tmp, &path) {
        eprintln!("sharkord: kunne ikke gemme config: {e}");
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod compat_tests {
    use super::*;

    #[test]
    fn old_config_without_new_prefs_still_loads() {
        // Older config files have no voice-header fields and no user_volumes.
        let json = r#"{
            "base_url": "https://chat.example",
            "identity": "user",
            "prefs": {
                "microphone_id": "mic-1",
                "noise_suppression": "strong",
                "last_channel_id": 5
            }
        }"#;
        let cfg: StoredConfig = serde_json::from_str(json).expect("old config loads");
        assert_eq!(cfg.base_url, "https://chat.example");
        assert_eq!(cfg.identity, "user");
        assert_eq!(cfg.prefs.microphone_id, "mic-1");
        assert_eq!(cfg.prefs.noise_suppression, "strong");
        assert_eq!(cfg.prefs.last_channel_id, Some(5));
        assert!(cfg.prefs.user_volumes.is_empty());
        assert!(!cfg.prefs.hide_non_video_participants);
        assert!(cfg.prefs.display_user_banners);
        assert!(cfg.prefs.always_show_voice_controls);
        assert!(!cfg.prefs.hide_own_screen_share);
        // Existing values are kept; everything else falls back to defaults.
        let expected = Prefs {
            microphone_id: "mic-1".to_string(),
            noise_suppression: "strong".to_string(),
            last_channel_id: Some(5),
            ..Prefs::default()
        };
        assert_eq!(cfg.prefs, expected);
    }

    #[test]
    fn config_without_prefs_uses_defaults() {
        let cfg: StoredConfig =
            serde_json::from_str(r#"{"base_url": "https://chat.example"}"#).expect("minimal config loads");
        assert_eq!(cfg.prefs, Prefs::default());
        assert_eq!(cfg.prefs.language, "da");
    }

    #[test]
    fn mute_sounds_default_on_and_can_be_turned_off() {
        let defaults: StoredConfig =
            serde_json::from_str(r#"{"prefs":{}}"#).expect("prefs defaults load");
        assert!(defaults.prefs.mute_sounds);

        let off: StoredConfig = serde_json::from_str(r#"{"prefs":{"mute_sounds":false}}"#)
            .expect("explicit mute_sounds loads");
        assert!(!off.prefs.mute_sounds);
    }

    #[test]
    fn adaptive_bitrate_default_on_and_can_be_turned_off() {
        let defaults: StoredConfig =
            serde_json::from_str(r#"{"prefs":{}}"#).expect("prefs defaults load");
        assert!(defaults.prefs.adaptive_bitrate);

        let off: StoredConfig = serde_json::from_str(r#"{"prefs":{"adaptive_bitrate":false}}"#)
            .expect("explicit adaptive_bitrate loads");
        assert!(!off.prefs.adaptive_bitrate);
    }

    #[test]
    fn audio_and_degradation_prefs_default_and_roundtrip() {
        let defaults: StoredConfig =
            serde_json::from_str(r#"{"prefs":{}}"#).expect("prefs defaults load");
        assert_eq!(defaults.prefs.microphone_bitrate_kbps, 128);
        assert!(!defaults.prefs.stereo_input);
        assert_eq!(defaults.prefs.screen_audio_bitrate_kbps, 128);
        assert_eq!(defaults.prefs.screen_degradation, "auto");

        let custom: StoredConfig = serde_json::from_str(
            r#"{"prefs":{"microphone_bitrate_kbps":256,"stereo_input":true,"screen_audio_bitrate_kbps":64,"screen_degradation":"framerate"}}"#,
        )
        .expect("custom audio prefs load");
        assert_eq!(custom.prefs.microphone_bitrate_kbps, 256);
        assert!(custom.prefs.stereo_input);
        assert_eq!(custom.prefs.screen_audio_bitrate_kbps, 64);
        assert_eq!(custom.prefs.screen_degradation, "framerate");
    }

    #[test]
    fn audio_bitrate_is_clamped_to_offered_choices() {
        assert_eq!(audio_bitrate_kbps(128), 128);
        assert_eq!(audio_bitrate_kbps(0), 64);
        assert_eq!(audio_bitrate_kbps(70), 64);
        assert_eq!(audio_bitrate_kbps(180), 192);
        assert_eq!(audio_bitrate_kbps(9999), 320);
    }

    #[test]
    fn old_default_english_is_reset_to_danish() {
        let mut prefs = Prefs {
            language: "en".to_string(),
            language_explicit: false,
            ..Prefs::default()
        };
        normalize_language(&mut prefs);
        assert_eq!(prefs.language, "da");

        // An explicit English choice is kept.
        prefs.language = "en".to_string();
        prefs.language_explicit = true;
        normalize_language(&mut prefs);
        assert_eq!(prefs.language, "en");

        // Unsupported languages fall back to Danish.
        prefs.language = "fr".to_string();
        prefs.language_explicit = true;
        normalize_language(&mut prefs);
        assert_eq!(prefs.language, "da");
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;

    #[test]
    fn token_is_never_written_unprotected() {
        let mut out = StoredConfig {
            token: Some("secret".to_string()),
            token_protected: Some("old".to_string()),
            ..Default::default()
        };
        // Protection failed: the clear-text token must be dropped.
        seal_token(&mut out, Some("secret"), None);
        assert_eq!(out.token, None);
        assert_eq!(out.token_protected, None);

        // Protection worked: only the protected value is kept.
        seal_token(&mut out, Some("secret"), Some("aabb".to_string()));
        assert_eq!(out.token, None);
        assert_eq!(out.token_protected.as_deref(), Some("aabb"));

        // No token: both fields are cleared.
        seal_token(&mut out, None, None);
        assert_eq!(out.token, None);
        assert_eq!(out.token_protected, None);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn token_is_protected_for_current_user() {
        let token = "test-token-123.abc.def";
        let protected = protect_token(token).expect("DPAPI protect");
        assert_ne!(protected, token);
        assert!(!protected.contains(token));
        assert_eq!(unprotect_token(&protected).as_deref(), Some(token));
    }

    #[test]
    fn hex_roundtrip() {
        let bytes = [0u8, 1, 15, 16, 127, 128, 255];
        assert_eq!(hex_decode(&hex_encode(&bytes)).as_deref(), Some(&bytes[..]));
        assert!(hex_decode("xyz").is_none());
    }
}
