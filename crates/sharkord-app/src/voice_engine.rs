//! WebRTC voice/screen engine: str0m in RTP mode against Sharkord's mediasoup SFU.
//!
//! Signaling (tRPC) runs in a tokio task. A dedicated std thread owns both
//! str0m peers (producer transport + consumer transport) and their UDP sockets.
//! Audio is Opus 48 kHz (mono, or stereo for the microphone when enabled; PT 112);
//! screen share is H.264 constrained
//! baseline (PT 102) with a selectable quality preset, packetized as RFC 6184
//! single NAL / FU-A.

use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sharkord_native::trpc::TrpcClient;
use str0m::bwe::BweKind;
use str0m::crypto::Fingerprint;
use str0m::format::{Codec, FormatParams};
use str0m::media::{MediaKind, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{RtpWrite, SeqNo, Ssrc};
use str0m::{Candidate, Event, IceCreds, Input, Output, Rtc, RtcConfig};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::audio_engine::{self, AudioPlayer, MicHandle};
use crate::screen_audio::{self, ScreenAudioHandle};
use crate::video_codec::{self, H264Decoder, H264Encoder, VideoCodec};

const PT_OPUS: u8 = 112;
const PT_H264_BASELINE: u8 = 102;
const PT_AV1: u8 = 105;
const MID_AUDIO: &str = "0";
const MID_VIDEO: &str = "1";
const MID_WEBCAM: &str = "2";
const MID_SCREEN_AUDIO: &str = "3";
/// Quality preset for screen sharing: capture size, frame rate and bitrate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScreenQuality {
    Low,
    Medium,
    High,
    Ultra,
    Custom {
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    },
}

impl ScreenQuality {
    pub const ALL: [ScreenQuality; 4] = [
        ScreenQuality::Low,
        ScreenQuality::Medium,
        ScreenQuality::High,
        ScreenQuality::Ultra,
    ];

    pub fn label(self) -> String {
        match self {
            ScreenQuality::Low => tr!("Lav (360p, 15 fps)", "Low (360p, 15 fps)").to_string(),
            ScreenQuality::Medium => tr!("Mellem (540p, 30 fps)", "Medium (540p, 30 fps)").to_string(),
            ScreenQuality::High => tr!("Høj (720p, 30 fps)", "High (720p, 30 fps)").to_string(),
            ScreenQuality::Ultra => tr!("Meget høj (1080p, 30 fps)", "Very high (1080p, 30 fps)").to_string(),
            ScreenQuality::Custom {
                width,
                height,
                fps,
                bitrate,
            } => tr_fmt!(
                "Brugerdefineret ({}x{}, {} fps, {} kbps)", "Custom ({}x{}, {} fps, {} kbps)",
                width,
                height,
                fps,
                bitrate / 1000
            ),
        }
    }

    pub fn max_size(self) -> (u32, u32) {
        match self {
            ScreenQuality::Low => (640, 360),
            ScreenQuality::Medium => (960, 540),
            ScreenQuality::High => (1280, 720),
            ScreenQuality::Ultra => (1920, 1080),
            ScreenQuality::Custom { width, height, .. } => (width, height),
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            ScreenQuality::Low => 15,
            ScreenQuality::Custom { fps, .. } => fps.max(1),
            _ => 30,
        }
    }

    pub fn bitrate(self) -> u32 {
        match self {
            ScreenQuality::Low => 800_000,
            ScreenQuality::Medium => 2_500_000,
            ScreenQuality::High => 4_500_000,
            ScreenQuality::Ultra => 8_000_000,
            ScreenQuality::Custom { bitrate, .. } => bitrate.max(100_000),
        }
    }
}

impl Default for ScreenQuality {
    fn default() -> Self {
        ScreenQuality::High
    }
}

/// What adaptive mode lowers first when the viewers' bandwidth is low.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScreenDegradation {
    /// Only lower the bitrate; keep resolution and frame rate.
    Auto,
    /// Lower resolution and frame rate together.
    Balanced,
    /// Keep the frame rate and lower the resolution.
    Framerate,
    /// Keep the resolution and lower the frame rate.
    Resolution,
}

impl ScreenDegradation {
    /// Read the stored preference text (`"auto"`, `"balanced"`,
    /// `"framerate"`, `"resolution"`); unknown values mean `Auto`.
    pub fn from_pref(value: &str) -> Self {
        match value {
            "balanced" => ScreenDegradation::Balanced,
            "framerate" => ScreenDegradation::Framerate,
            "resolution" => ScreenDegradation::Resolution,
            _ => ScreenDegradation::Auto,
        }
    }
}

/// Audio and screen-share options from the user's client preferences.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VoiceOptions {
    /// Microphone Opus bitrate in kbit/s (64-320).
    pub mic_bitrate_kbps: u32,
    /// Send the microphone as stereo.
    pub stereo_input: bool,
    /// Screen sound Opus bitrate in kbit/s (64-320).
    pub screen_audio_bitrate_kbps: u32,
    /// What adaptive mode lowers first.
    pub screen_degradation: ScreenDegradation,
}

impl Default for VoiceOptions {
    fn default() -> Self {
        VoiceOptions {
            mic_bitrate_kbps: 128,
            stereo_input: false,
            screen_audio_bitrate_kbps: 128,
            screen_degradation: ScreenDegradation::Auto,
        }
    }
}

const CAMERA_BITRATE: u32 = 1_500_000;
/// Headroom kept free for voice audio and packet overhead when the video
/// bitrate follows the bandwidth estimate from the viewers.
const ADAPTIVE_HEADROOM_BPS: u32 = 80_000;
/// Lowest screen-share bitrate adaptive mode will lower to.
const ADAPTIVE_MIN_SCREEN_BPS: u32 = 250_000;
/// Lowest camera bitrate adaptive mode will lower to.
const ADAPTIVE_MIN_CAMERA_BPS: u32 = 200_000;

/// Video stream that sends on the producer transport (both share one
/// bandwidth estimate from the remote side).
#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoStream {
    Screen,
    Camera,
}

/// Shared between the engine, the media loop and the capture threads:
/// whether adaptive bitrate is on, which video streams are sending, and the
/// latest bandwidth estimate reported by the remote side (bits per second,
/// 0 = no estimate yet).
#[derive(Clone)]
struct AdaptiveBitrate {
    enabled: Arc<AtomicBool>,
    estimate_bps: Arc<AtomicU32>,
    screen_active: Arc<AtomicBool>,
    camera_active: Arc<AtomicBool>,
    /// Chosen bitrate of the running screen share (for the estimate split).
    screen_base_bps: Arc<AtomicU32>,
}

impl AdaptiveBitrate {
    fn new(enabled: bool) -> Self {
        AdaptiveBitrate {
            enabled: Arc::new(AtomicBool::new(enabled)),
            estimate_bps: Arc::new(AtomicU32::new(0)),
            screen_active: Arc::new(AtomicBool::new(false)),
            camera_active: Arc::new(AtomicBool::new(false)),
            screen_base_bps: Arc::new(AtomicU32::new(0)),
        }
    }

    fn screen_started(&self, base_bps: u32) {
        self.screen_base_bps.store(base_bps, Ordering::Relaxed);
        self.screen_active.store(true, Ordering::Relaxed);
        self.reset_estimate();
    }

    fn screen_stopped(&self) {
        self.screen_active.store(false, Ordering::Relaxed);
    }

    fn camera_started(&self) {
        self.camera_active.store(true, Ordering::Relaxed);
        self.reset_estimate();
    }

    fn camera_stopped(&self) {
        self.camera_active.store(false, Ordering::Relaxed);
    }

    /// Bandwidth available to one video stream for the current estimate. When
    /// screen and camera send at the same time, they share the estimate in
    /// proportion to their chosen bitrates.
    fn budget(&self, stream: VideoStream, base_bps: u32) -> Option<u32> {
        let estimate = self.estimate()?;
        let other = match stream {
            VideoStream::Screen if self.camera_active.load(Ordering::Relaxed) => {
                Some(CAMERA_BITRATE as u64)
            }
            VideoStream::Camera if self.screen_active.load(Ordering::Relaxed) => {
                let base = self.screen_base_bps.load(Ordering::Relaxed);
                if base > 0 {
                    Some(base as u64)
                } else {
                    None
                }
            }
            _ => None,
        };
        Some(split_estimate(estimate, base_bps, other))
    }

    fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn set_estimate(&self, bps: u64) {
        let clamped = bps.min(u32::MAX as u64) as u32;
        self.estimate_bps.store(clamped, Ordering::Relaxed);
    }

    fn estimate(&self) -> Option<u32> {
        match self.estimate_bps.load(Ordering::Relaxed) {
            0 => None,
            bps => Some(bps),
        }
    }

    /// Drop the current estimate so a new stream starts at its chosen quality
    /// until the viewers report a new limit.
    fn reset_estimate(&self) {
        self.estimate_bps.store(0, Ordering::Relaxed);
    }
}

/// Share one transport-wide estimate between two video streams that send at
/// the same time, in proportion to their chosen bitrates.
fn split_estimate(estimate_bps: u32, base_bps: u32, other_base_bps: Option<u64>) -> u32 {
    match other_base_bps {
        Some(other) if other > 0 => {
            let total = base_bps as u64 + other;
            (estimate_bps as u64 * base_bps as u64 / total).min(u32::MAX as u64) as u32
        }
        _ => estimate_bps,
    }
}

/// Pick the encoder bitrate for the current bandwidth estimate. The chosen
/// quality bitrate is the ceiling; a lower estimate lowers the bitrate after
/// room for audio and overhead, never below `min_bps`.
fn adaptive_bitrate_target(base_bps: u32, min_bps: u32, estimate_bps: Option<u32>) -> u32 {
    let Some(estimate) = estimate_bps else {
        return base_bps;
    };
    let usable = estimate.saturating_sub(ADAPTIVE_HEADROOM_BPS) as u64 * 85 / 100;
    let usable = usable.min(u32::MAX as u64) as u32;
    usable.clamp(min_bps.min(base_bps), base_bps)
}

/// True when the encoder bitrate should move from `current` to `want`.
/// Drops take effect at once; increases need a clear margin so the bitrate
/// does not flap around the estimate.
fn bitrate_should_change(current: u32, want: u32) -> bool {
    if current == 0 {
        return want > 0;
    }
    if want < current {
        (current - want) as u64 * 100 >= current as u64 * 5
    } else if want > current {
        (want - current) as u64 * 100 >= current as u64 * 15
    } else {
        false
    }
}

/// Retune a running encoder from the current estimate, at most once a second.
/// Returns true when the bitrate changed and the next frame should be a
/// keyframe so the new bitrate starts cleanly.
fn retune_encoder(
    enc: &mut H264Encoder,
    adaptive: &AdaptiveBitrate,
    stream: VideoStream,
    base_bps: u32,
    min_bps: u32,
    last_check: &mut Instant,
) -> bool {
    if last_check.elapsed() < Duration::from_millis(1000) {
        return false;
    }
    *last_check = Instant::now();
    let want = if adaptive.enabled() {
        adaptive_bitrate_target(base_bps, min_bps, adaptive.budget(stream, base_bps))
    } else {
        base_bps
    };
    bitrate_should_change(enc.bitrate_bps(), want) && enc.set_bitrate(want)
}

/// Capture size and frame rate for the screen stream under the current
/// bandwidth budget. `Auto` keeps the chosen size and frame rate (only the
/// bitrate drops); the other modes lower resolution, frame rate or both in
/// steps as the budget falls relative to `base_bps`. Width and height stay
/// even and at least 160x90; the frame rate stays between 5 and `base_fps`.
fn screen_degradation_plan(
    pref: ScreenDegradation,
    base_w: u32,
    base_h: u32,
    base_fps: u32,
    base_bps: u32,
    budget_bps: Option<u32>,
) -> (u32, u32, u32) {
    let even = |v: u32| v & !1;
    let full_w = even(base_w.max(2));
    let full_h = even(base_h.max(2));
    let base_fps = base_fps.max(1);
    if pref == ScreenDegradation::Auto || base_w < 2 || base_h < 2 || base_bps == 0 {
        return (full_w, full_h, base_fps);
    }
    let Some(budget) = budget_bps else {
        return (full_w, full_h, base_fps);
    };
    let ratio = budget as f64 / base_bps as f64;
    let (res_pct, fps_pct) = match pref {
        ScreenDegradation::Auto => (100, 100),
        ScreenDegradation::Balanced => {
            if ratio < 0.20 {
                (40, 50)
            } else if ratio < 0.40 {
                (60, 66)
            } else if ratio < 0.65 {
                (75, 100)
            } else {
                (100, 100)
            }
        }
        ScreenDegradation::Framerate => {
            if ratio < 0.20 {
                (35, 100)
            } else if ratio < 0.40 {
                (50, 100)
            } else if ratio < 0.65 {
                (70, 100)
            } else {
                (100, 100)
            }
        }
        ScreenDegradation::Resolution => {
            if ratio < 0.20 {
                (100, 33)
            } else if ratio < 0.40 {
                (100, 50)
            } else if ratio < 0.65 {
                (100, 66)
            } else {
                (100, 100)
            }
        }
    };
    let scale = |v: u32, pct: u32, min: u32| -> u32 {
        if pct >= 100 {
            return v;
        }
        let scaled = ((v as u64 * pct as u64) / 100) as u32;
        even(scaled.max(min.min(v))).min(v)
    };
    let w = scale(full_w, res_pct, 160);
    let h = scale(full_h, res_pct, 90);
    let fps = if fps_pct >= 100 {
        base_fps
    } else {
        (((base_fps as u64 * fps_pct as u64) / 100) as u32)
            .max(5.min(base_fps))
            .min(base_fps)
    };
    (w, h, fps)
}

const VIDEO_MTU_PAYLOAD: usize = 1150;

/// Total number of Opus RTP packets received from remote peers (diagnostics).
static RX_AUDIO_PACKETS: AtomicU64 = AtomicU64::new(0);
static RX_SCREEN_AUDIO_PACKETS: AtomicU64 = AtomicU64::new(0);

pub fn rx_audio_packets() -> u64 {
    RX_AUDIO_PACKETS.load(Ordering::Relaxed)
}

pub fn rx_screen_audio_packets() -> u64 {
    RX_SCREEN_AUDIO_PACKETS.load(Ordering::Relaxed)
}

/// One decoded or preview frame. The shared map holds only the newest frame
/// per stream, so a busy UI drops stale frames instead of queueing them.
#[derive(Clone)]
pub struct SharedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// Called after a frame arrives so the UI can draw right away instead of
/// waiting for a repaint timer. Keeps this module independent of the UI crate.
pub type FrameWake = Arc<dyn Fn() + Send + Sync>;

/// Newest frame per stream key, shared between the voice threads and the UI.
pub struct SharedFramesInner {
    frames: Mutex<HashMap<String, SharedFrame>>,
    wake: Option<FrameWake>,
}

pub type SharedFrames = Arc<SharedFramesInner>;

pub fn new_shared_frames(wake: Option<FrameWake>) -> SharedFrames {
    Arc::new(SharedFramesInner {
        frames: Mutex::new(HashMap::new()),
        wake,
    })
}

fn wake_ui(frames: &SharedFrames) {
    if let Some(wake) = &frames.wake {
        wake();
    }
}

pub fn store_frame(
    frames: &SharedFrames,
    key: String,
    width: u32,
    height: u32,
    rgba: Arc<Vec<u8>>,
) {
    {
        let mut guard = frames.frames.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            key,
            SharedFrame {
                width,
                height,
                rgba,
            },
        );
    }
    wake_ui(frames);
}

pub fn remove_frame(frames: &SharedFrames, key: &str) {
    {
        let mut guard = frames.frames.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(key);
    }
    wake_ui(frames);
}

pub fn clear_frames(frames: &SharedFrames) {
    {
        let mut guard = frames.frames.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }
    wake_ui(frames);
}

/// Take the newest frame per stream for drawing in the UI.
pub fn take_frames(frames: &SharedFrames) -> Vec<(String, SharedFrame)> {
    let mut guard = frames.frames.lock().unwrap_or_else(|e| e.into_inner());
    guard.drain().collect()
}

#[cfg(test)]
mod shared_frame_tests {
    use super::*;

    #[test]
    fn newest_frame_per_stream_is_kept() {
        let frames = new_shared_frames(None);
        store_frame(&frames, "audio:1".to_string(), 2, 2, Arc::new(vec![1; 16]));
        store_frame(&frames, "screen:2".to_string(), 4, 4, Arc::new(vec![2; 64]));
        store_frame(&frames, "audio:1".to_string(), 2, 2, Arc::new(vec![3; 16]));
        let mut taken = take_frames(&frames);
        taken.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(taken.len(), 2);
        assert_eq!(*taken[0].1.rgba, vec![3; 16]);
        assert_eq!(taken[1].1.width, 4);
        // Taking drains the map; removal and clear stay safe on other keys.
        assert!(take_frames(&frames).is_empty());
        store_frame(&frames, "k".to_string(), 1, 1, Arc::new(vec![0; 4]));
        remove_frame(&frames, "k");
        assert!(take_frames(&frames).is_empty());
        store_frame(&frames, "k".to_string(), 1, 1, Arc::new(vec![0; 4]));
        clear_frames(&frames);
        assert!(take_frames(&frames).is_empty());
    }
}

pub enum EngineCommand {
    StartScreenShare {
        /// `None` = all system audio (except Sharkord itself), `Some(pid)` = only that app/game.
        audio_pid: Option<u32>,
        audio_enabled: bool,
        quality: ScreenQuality,
        /// Monitor or window to capture.
        target: video_codec::CaptureTarget,
        /// Video codec for the screen stream (H.264 or AV1).
        codec: VideoCodec,
    },
    StopScreenShare,
    StartCamera {
        device_index: usize,
        width: u32,
        height: u32,
        fps: u32,
    },
    StopCamera,
    SetMicMuted(bool),
    SetSoundMuted(bool),
    /// Replace the microphone noise filters during a call.
    SetMicFilters(audio_engine::MicFilterConfig),
    /// Turn adaptive video bitrate on or off during a call.
    SetAdaptiveBitrate(bool),
    /// Change the playback gain for one remote user's audio streams.
    SetUserVolume { user_id: i64, volume: f32 },
    Shutdown,
}

#[derive(Clone, Debug, Default)]
pub struct VoiceStreamStats {
    pub label: String,
    pub bytes: u64,
    pub packets: u64,
    pub bitrate_bps: u64,
    pub loss_pct: Option<f32>,
    pub rtt_ms: Option<f32>,
    pub nacks: u64,
    pub plis: u64,
    pub firs: u64,
}

#[derive(Clone, Debug, Default)]
pub struct VoiceTransportStats {
    pub role: String,
    pub state: String,
    pub ice: String,
    pub dtls: String,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub bitrate_sent_bps: u64,
    pub bitrate_received_bps: u64,
    pub rtt_ms: Option<f32>,
    pub loss_sent_pct: Option<f32>,
    pub loss_received_pct: Option<f32>,
    pub available_out_bps: Option<u64>,
    pub local_addr: Option<String>,
    pub remote_addr: Option<String>,
    pub protocol: Option<String>,
    pub streams: Vec<VoiceStreamStats>,
}

#[derive(Clone, Debug, Default)]
pub struct VoiceStats {
    pub producer: VoiceTransportStats,
    pub consumer: VoiceTransportStats,
}

pub enum EngineEvent {
    Status(String),
    Error(String),
    /// The media transport lost its ICE connection (network change, sleep).
    ConnectionLost,
    State {
        sharing_screen: bool,
        webcam: bool,
    },
    Stats(VoiceStats),
    VideoFrame {
        key: String,
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
    },
    VideoClosed {
        key: String,
    },
}

pub struct VoiceEngine {
    pub cmd_tx: UnboundedSender<EngineCommand>,
    pub ev_rx: mpsc::Receiver<EngineEvent>,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    pub(crate) task: Option<tokio::task::JoinHandle<()>>,
    /// Set once both media transports connected; false when setup failed.
    pub(crate) connected: Arc<AtomicBool>,
}

impl VoiceEngine {
    /// True when the media transports connected at least once.
    pub fn was_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    pub fn is_finished(&self) -> bool {
        self.task
            .as_ref()
            .map(|task| task.is_finished())
            .unwrap_or(true)
    }

    /// Stop the engine and wait until its task has fully ended, so an old
    /// connection cannot call the voice RPCs while a new one is starting.
    pub async fn shutdown(mut self) {
        if let Some(cancel) = self.cancel.as_ref() {
            cancel.store(true, Ordering::SeqCst);
        }
        let _ = self.cmd_tx.send(EngineCommand::Shutdown);
        if let Some(mut task) = self.task.take() {
            if tokio::time::timeout(Duration::from_millis(2500), &mut task)
                .await
                .is_err()
            {
                task.abort();
            }
        }
    }
}

pub fn spawn(
    trpc: Arc<TrpcClient>,
    own_user_id: i64,
    channel_id: i64,
    base_url: &str,
    mic_device: Option<String>,
    output_device: Option<String>,
    hardware_acceleration: bool,
    mic_filters: audio_engine::MicFilterConfig,
) -> Result<VoiceEngine, String> {
    spawn_inner(
        trpc,
        own_user_id,
        channel_id,
        base_url,
        mic_device,
        output_device,
        hardware_acceleration,
        true,
        VoiceOptions::default(),
        mic_filters,
        false,
        false,
        "",
        None,
    )
}

/// Like `spawn`, but starts with the chosen microphone/sound mute state so no
/// audio is sent or played before the user's choice is applied. Video frames
/// are written to `frames` (newest frame per stream key).
pub fn spawn_with_state(
    trpc: Arc<TrpcClient>,
    own_user_id: i64,
    channel_id: i64,
    base_url: &str,
    mic_device: Option<String>,
    output_device: Option<String>,
    hardware_acceleration: bool,
    adaptive_bitrate: bool,
    voice_options: VoiceOptions,
    mic_filters: audio_engine::MicFilterConfig,
    initial_mic_muted: bool,
    initial_sound_muted: bool,
    gpu_name: &str,
    frames: SharedFrames,
) -> Result<VoiceEngine, String> {
    spawn_inner(
        trpc,
        own_user_id,
        channel_id,
        base_url,
        mic_device,
        output_device,
        hardware_acceleration,
        adaptive_bitrate,
        voice_options,
        mic_filters,
        initial_mic_muted,
        initial_sound_muted,
        gpu_name,
        Some(frames),
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_inner(
    trpc: Arc<TrpcClient>,
    own_user_id: i64,
    channel_id: i64,
    base_url: &str,
    mic_device: Option<String>,
    output_device: Option<String>,
    hardware_acceleration: bool,
    adaptive_bitrate: bool,
    voice_options: VoiceOptions,
    mic_filters: audio_engine::MicFilterConfig,
    initial_mic_muted: bool,
    initial_sound_muted: bool,
    gpu_name: &str,
    frames: Option<SharedFrames>,
) -> Result<VoiceEngine, String> {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<EngineCommand>();
    let (ev_tx, ev_rx) = mpsc::channel::<EngineEvent>(128);
    let server_hosts = server_host_ips(base_url);
    let cancel = Arc::new(AtomicBool::new(false));
    let task_cancel = cancel.clone();
    let connected = Arc::new(AtomicBool::new(false));
    let task_connected = connected.clone();
    let gpu_name = gpu_name.to_string();
    let task = tokio::spawn(async move {
        let ev_err = ev_tx.clone();
        if let Err(e) = run(
            trpc,
            own_user_id,
            channel_id,
            server_hosts,
            mic_device,
            output_device,
            hardware_acceleration,
            adaptive_bitrate,
            voice_options,
            mic_filters,
            initial_mic_muted,
            initial_sound_muted,
            gpu_name,
            &task_cancel,
            &mut cmd_rx,
            ev_tx,
            frames,
            task_connected,
        )
        .await
        {
            let _ = ev_err.try_send(EngineEvent::Error(e));
        }
    });
    Ok(VoiceEngine {
        cmd_tx,
        ev_rx,
        cancel: Some(cancel),
        task: Some(task),
        connected,
    })
}

// ---------------------------------------------------------------------------
// str0m peer plumbing
// ---------------------------------------------------------------------------

struct Peer {
    rtc: Rtc,
    socket: UdpSocket,
    local_addr: SocketAddr,
}

fn build_rtc() -> Rtc {
    let mut cfg = RtcConfig::new()
        .set_rtp_mode(true)
        .set_stats_interval(Some(Duration::from_secs(1)))
        .clear_codecs();
    cfg.codec_config().add_config(
        Pt::from(PT_OPUS),
        None,
        Codec::Opus,
        "48000".parse().unwrap(),
        Some(2),
        FormatParams::default(),
    );
    // Level 5.1 covers 1440p60 and 2160p30. The old 3.1 level only covered 720p30.
    cfg.codec_config()
        .add_h264(Pt::from(102u8), None, true, 0x42e033);
    cfg.codec_config()
        .add_h264(Pt::from(103u8), None, true, 0x640032);
    cfg.codec_config()
        .add_h264(Pt::from(104u8), None, true, 0x4d0032);
    cfg.codec_config().add_config(
        Pt::from(PT_AV1),
        None,
        Codec::Av1,
        "90000".parse().unwrap(),
        None,
        FormatParams::default(),
    );
    cfg.build(Instant::now())
}

/// Picks the local IPv4 address that routes to the server's announced ICE
/// candidate. Loopback is used only when that route really is loopback.
fn pick_local_ip(remote: Option<SocketAddr>) -> std::net::IpAddr {
    let target = match remote {
        Some(a) if a.is_ipv4() => a,
        _ => SocketAddr::from(([8u8, 8, 8, 8], 80)),
    };
    let fallback = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
    let Ok(probe) = UdpSocket::bind("0.0.0.0:0") else {
        return fallback;
    };
    if probe.connect(target).is_err() {
        return fallback;
    }
    match probe.local_addr() {
        Ok(local) if !local.ip().is_unspecified() => local.ip(),
        _ => fallback,
    }
}

/// IPv4 addresses of the server host from the HTTP base URL.
fn server_host_ips(base_url: &str) -> Vec<std::net::IpAddr> {
    use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
    let host = sharkord_core::url::host_of(base_url);
    if host.is_empty() {
        return Vec::new();
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![ip];
    }
    if host.eq_ignore_ascii_case("localhost") {
        return vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    }
    (host, 0u16)
        .to_socket_addrs()
        .map(|it| it.map(|a| a.ip()).filter(|ip| ip.is_ipv4()).collect())
        .unwrap_or_default()
}

fn make_peer(params: &Value, server_hosts: &[std::net::IpAddr]) -> Result<(Peer, Value), String> {
    // Collect the server's UDP candidates first so the local socket can bind to
    // the network interface that actually reaches them.
    let mut remote_addrs: Vec<SocketAddr> = Vec::new();
    if let Some(cands) = params["iceCandidates"].as_array() {
        for c in cands {
            let proto = c["protocol"].as_str().unwrap_or("udp");
            if !proto.eq_ignore_ascii_case("udp") {
                continue;
            }
            let ip = c["ip"].as_str().unwrap_or("");
            let port = c["port"].as_u64().unwrap_or(0) as u16;
            if let Ok(addr) = format!("{ip}:{port}").parse::<SocketAddr>() {
                if addr.is_ipv4() {
                    remote_addrs.push(addr);
                }
            }
        }
    }
    let local_ip = pick_local_ip(remote_addrs.first().copied());
    // A server behind NAT often announces its public address while its media
    // port listens on all local interfaces. Also try the local interface that
    // routes to the announced candidate and the host we reached over HTTP, on
    // the same UDP ports.
    let ports: Vec<u16> = {
        let mut p: Vec<u16> = remote_addrs.iter().map(|a| a.port()).collect();
        p.sort_unstable();
        p.dedup();
        p
    };
    let mut extra: Vec<std::net::IpAddr> = server_hosts.to_vec();
    extra.push(local_ip);
    for ip in extra {
        if !ip.is_ipv4() {
            continue;
        }
        for port in &ports {
            let addr = SocketAddr::new(ip, *port);
            if !remote_addrs.contains(&addr) {
                remote_addrs.push(addr);
            }
        }
    }
    let socket =
        UdpSocket::bind(SocketAddr::new(local_ip, 0)).map_err(|e| format!("socket: {e}"))?;
    socket
        .set_nonblocking(true)
        .map_err(|e| format!("nonblocking: {e}"))?;
    let local_addr = socket.local_addr().map_err(|e| format!("local_addr: {e}"))?;
    let mut rtc = build_rtc();
    let local_candidate =
        Candidate::host(local_addr, "udp").map_err(|e| format!("candidate: {e:?}"))?;
    if rtc.add_local_candidate(local_candidate).is_none() {
        return Err(tr!("kunne ikke tilføje lokal kandidat", "could not add local candidate").to_string());
    }

    let ice = &params["iceParameters"];
    let creds = IceCreds {
        ufrag: ice["usernameFragment"]
            .as_str()
            .ok_or(tr!("mangler usernameFragment", "missing usernameFragment"))?
            .to_string(),
        pass: ice["password"]
            .as_str()
            .ok_or(tr!("mangler password", "missing password"))?
            .to_string(),
    };
    let fps = params["dtlsParameters"]["fingerprints"]
        .as_array()
        .ok_or(tr!("mangler dtls fingerprints", "missing DTLS fingerprints"))?;
    let fp = fps
        .iter()
        .find(|f| {
            f["algorithm"]
                .as_str()
                .map(|a| a.eq_ignore_ascii_case("sha-256"))
                .unwrap_or(false)
        })
        .or_else(|| fps.first())
        .ok_or(tr!("tomme dtls fingerprints", "empty DTLS fingerprints"))?;
    let hash_func = fp["algorithm"]
        .as_str()
        .ok_or(tr!("mangler fingerprint-algoritme", "missing fingerprint algorithm"))?
        .to_lowercase();
    let value = fp["value"].as_str().ok_or(tr!("mangler fingerprint-værdi", "missing fingerprint value"))?;
    let bytes: Vec<u8> = value
        .split(':')
        .map(|h| u8::from_str_radix(h, 16))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("fingerprint: {e}"))?;
    let remote_fp = Fingerprint { hash_func, bytes };

    for addr in &remote_addrs {
        if let Ok(cand) = Candidate::host(*addr, "udp") {
            let _ = rtc.add_remote_candidate(cand);
        }
    }

    let local_fp = {
        let mut api = rtc.direct_api();
        api.set_remote_ice_credentials(creds);
        api.set_remote_fingerprint(remote_fp);
        api.set_ice_controlling(true);
        api.local_dtls_fingerprint().clone()
    };
    rtc.direct_api()
        .start_dtls(true)
        .map_err(|e| format!("start_dtls: {e}"))?;

    {
        let mut api = rtc.direct_api();
        api.declare_media(MID_AUDIO.into(), MediaKind::Audio);
        api.declare_media(MID_VIDEO.into(), MediaKind::Video);
        api.declare_media(MID_WEBCAM.into(), MediaKind::Video);
        api.declare_media(MID_SCREEN_AUDIO.into(), MediaKind::Audio);
    }

    let fp_value = local_fp
        .bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let dtls = json!({
        "role": "client",
        "fingerprints": [{ "algorithm": local_fp.hash_func, "value": fp_value }]
    });

    Ok((
        Peer {
            rtc,
            socket,
            local_addr,
        },
        dtls,
    ))
}

fn drain_outputs(peer: &mut Peer, events: &mut Vec<Event>) -> Result<(), String> {
    loop {
        match peer.rtc.poll_output() {
            Ok(Output::Timeout(_)) => break,
            Ok(Output::Transmit(v)) => {
                let _ = peer.socket.send_to(&v.contents, v.destination);
            }
            Ok(Output::Event(e)) => events.push(e),
            Err(e) => return Err(format!("poll_output: {e}")),
        }
    }
    Ok(())
}

fn pump(peer: &mut Peer, now: Instant, events: &mut Vec<Event>) -> Result<(), String> {
    peer.rtc
        .handle_input(Input::Timeout(now))
        .map_err(|e| format!("timeout input: {e}"))?;
    drain_outputs(peer, events)?;
    let mut buf = [0u8; 2048];
    loop {
        match peer.socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                let contents = (&buf[..n])
                    .try_into()
                    .map_err(|e| format!("receive convert: {e}"))?;
                peer.rtc
                    .handle_input(Input::Receive(
                        now,
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: peer.local_addr,
                            contents,
                        },
                    ))
                    .map_err(|e| format!("receive input: {e}"))?;
                drain_outputs(peer, events)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            // On Windows a UDP socket reports an ICMP "port unreachable" (from
            // an earlier send to an unreachable ICE candidate) as WSAECONNRESET
            // on the next recv. The socket is still valid; ignore it and keep
            // reading.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionRefused
                        | std::io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("recv: {e}")),
        }
    }
    Ok(())
}

async fn wait_both_connected(
    a: &mut Peer,
    b: &mut Peer,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut ca = false;
    let mut cb = false;
    let mut events = Vec::new();
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return Ok(());
        }
        pump(a, Instant::now(), &mut events)?;
        for ev in events.drain(..) {
            if matches!(ev, Event::Connected) {
                ca = true;
            }
        }
        pump(b, Instant::now(), &mut events)?;
        for ev in events.drain(..) {
            if matches!(ev, Event::Connected) {
                cb = true;
            }
        }
        if ca && cb {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Err(tr!("WebRTC-transport blev ikke forbundet inden 8 s", "WebRTC transport was not connected within 8 s").to_string())
}

// ---------------------------------------------------------------------------
// Media thread
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum RxKind {
    Audio(String),
    Video(String, VideoCodec),
}

enum MediaMsg {
    AudioTx {
        ssrc: u32,
        payload: Vec<u8>,
    },
    VideoTx {
        ssrc: u32,
        data: Vec<u8>,
        fps: u32,
        codec: VideoCodec,
        keyframe: bool,
    },
    AddRx {
        ssrc: u32,
        kind: RxKind,
    },
    RemoveRx {
        key: String,
    },
    SetSoundMuted(bool),
    SetStreamVolume { stream: String, volume: f32 },
    Stop,
}

const MAX_VIDEO_AU_BYTES: usize = 24 * 1024 * 1024;
const MAX_VIDEO_NAL_BYTES: usize = 8 * 1024 * 1024;
const MAX_VIDEO_NALS: usize = 512;
const MAX_VIDEO_OBUS: usize = 512;

#[derive(Default)]
struct Depacketizer {
    nals: Vec<Vec<u8>>,
    fu: Option<Vec<u8>>,
    last_ts: Option<u32>,
    au_bytes: usize,
}

impl Depacketizer {
    fn reset(&mut self) {
        self.nals.clear();
        self.fu = None;
        self.au_bytes = 0;
    }

    /// Add one complete NAL. Returns false when the buffer limits are hit.
    fn push_nal(&mut self, nal: Vec<u8>) -> bool {
        if nal.is_empty() {
            return true;
        }
        if nal.len() > MAX_VIDEO_NAL_BYTES
            || self.nals.len() >= MAX_VIDEO_NALS
            || self.au_bytes + nal.len() > MAX_VIDEO_AU_BYTES
        {
            self.reset();
            return false;
        }
        self.au_bytes += nal.len();
        self.nals.push(nal);
        true
    }

    fn push(&mut self, ts: u32, marker: bool, payload: &[u8]) -> Option<(Vec<u8>, bool, u64)> {
        let mut out = None;
        if let Some(last) = self.last_ts {
            if last != ts && !self.nals.is_empty() {
                out = Some(self.take_au(last));
            }
        }
        self.last_ts = Some(ts);
        if payload.is_empty() {
            return out;
        }
        let nal_type = payload[0] & 0x1f;
        match nal_type {
            1..=23 => {
                if !self.push_nal(payload.to_vec()) {
                    return None;
                }
            }
            24 => {
                // STAP-A
                let mut i = 1;
                while i + 2 <= payload.len() {
                    let size = u16::from_be_bytes([payload[i], payload[i + 1]]) as usize;
                    i += 2;
                    if i + size > payload.len() {
                        break;
                    }
                    if !self.push_nal(payload[i..i + size].to_vec()) {
                        return None;
                    }
                    i += size;
                }
            }
            28 => {
                // FU-A
                if payload.len() >= 2 {
                    let indicator = payload[0];
                    let fu = payload[1];
                    let start = fu & 0x80 != 0;
                    let end = fu & 0x40 != 0;
                    let t = fu & 0x1f;
                    if start {
                        if payload.len() - 2 > MAX_VIDEO_NAL_BYTES {
                            self.reset();
                            return None;
                        }
                        self.fu = Some(vec![(indicator & 0xe0) | t]);
                    }
                    let overflow = match self.fu.as_ref() {
                        Some(buf) => buf.len() + payload.len() - 2 > MAX_VIDEO_NAL_BYTES,
                        None => false,
                    };
                    if overflow {
                        self.reset();
                        return None;
                    }
                    let mut completed = None;
                    if let Some(buf) = self.fu.as_mut() {
                        buf.extend_from_slice(&payload[2..]);
                        if end {
                            completed = self.fu.take();
                        }
                    }
                    if let Some(done) = completed {
                        if !self.push_nal(done) {
                            return None;
                        }
                    }
                }
            }
            _ => {}
        }
        if marker && out.is_none() && !self.nals.is_empty() {
            out = Some(self.take_au(ts));
        }
        out
    }

    fn take_au(&mut self, ts: u32) -> (Vec<u8>, bool, u64) {
        let nals = std::mem::take(&mut self.nals);
        self.fu = None;
        self.au_bytes = 0;
        let key = video_codec::is_keyframe(&nals);
        let annexb = video_codec::annexb_from_nals(&nals);
        (annexb, key, ts as u64)
    }
}

fn read_leb128_at(data: &[u8], pos: &mut usize) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let b = *data.get(*pos)?;
        *pos += 1;
        value |= ((b & 0x7f) as usize) << shift;
        if b & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
}

/// Depacketizes the AV1 RTP payload format (aggregation header + OBU
/// elements) into one OBU temporal unit for the decoder.
#[derive(Default)]
struct Av1Depacketizer {
    /// Completed OBU elements (RTP form: header without size bit + payload).
    obus: Vec<Vec<u8>>,
    /// OBU element that continues in the next packet.
    pending: Option<Vec<u8>>,
    last_ts: Option<u32>,
    keyframe: bool,
    total_bytes: usize,
}

impl Av1Depacketizer {
    fn reset(&mut self) {
        self.obus.clear();
        self.pending = None;
        self.keyframe = false;
        self.total_bytes = 0;
    }

    fn account_room(&mut self, len: usize) -> bool {
        if self.total_bytes + len > MAX_VIDEO_AU_BYTES || self.obus.len() >= MAX_VIDEO_OBUS {
            return false;
        }
        self.total_bytes += len;
        true
    }

    fn push(&mut self, ts: u32, marker: bool, payload: &[u8]) -> Option<(Vec<u8>, bool, u64)> {
        let mut out = None;
        if let Some(last) = self.last_ts {
            if last != ts && (!self.obus.is_empty() || self.pending.is_some()) {
                out = Some(self.take_au(last));
            }
        }
        self.last_ts = Some(ts);
        if payload.is_empty() {
            return out;
        }
        let agg = payload[0];
        let z = agg & 0x80 != 0;
        let y = agg & 0x40 != 0;
        let w = ((agg >> 4) & 0x03) as usize;
        let n = agg & 0x08 != 0;
        if n && !z {
            self.keyframe = true;
        }
        let body = &payload[1..];
        let mut elems: Vec<&[u8]> = Vec::new();
        if w == 0 {
            let mut pos = 0usize;
            while pos < body.len() {
                let Some(len) = read_leb128_at(body, &mut pos) else {
                    break;
                };
                if pos + len > body.len() {
                    break;
                }
                elems.push(&body[pos..pos + len]);
                pos += len;
            }
        } else {
            let mut pos = 0usize;
            for _ in 0..w.saturating_sub(1) {
                let Some(len) = read_leb128_at(body, &mut pos) else {
                    break;
                };
                if pos + len > body.len() {
                    break;
                }
                elems.push(&body[pos..pos + len]);
                pos += len;
            }
            if pos < body.len() {
                elems.push(&body[pos..]);
            }
        }
        for (idx, el) in elems.iter().enumerate() {
            if idx == 0 && z {
                if self.pending.is_none() {
                    continue;
                }
                let existing = self.pending.as_ref().map_or(0, |p| p.len());
                if existing + el.len() > MAX_VIDEO_NAL_BYTES || !self.account_room(el.len()) {
                    self.reset();
                    return None;
                }
                if let Some(p) = self.pending.as_mut() {
                    p.extend_from_slice(el);
                }
            } else {
                if el.len() > MAX_VIDEO_NAL_BYTES || !self.account_room(el.len()) {
                    self.reset();
                    return None;
                }
                if let Some(p) = self.pending.take() {
                    if !p.is_empty() {
                        if self.obus.len() >= MAX_VIDEO_OBUS {
                            self.reset();
                            return None;
                        }
                        self.obus.push(p);
                    }
                }
                self.pending = Some(el.to_vec());
            }
        }
        if !y {
            if let Some(p) = self.pending.take() {
                if !p.is_empty() {
                    if self.obus.len() >= MAX_VIDEO_OBUS {
                        self.reset();
                        return None;
                    }
                    self.obus.push(p);
                }
            }
        }
        if marker && out.is_none() && (!self.obus.is_empty() || self.pending.is_some()) {
            out = Some(self.take_au(ts));
        }
        out
    }

    fn take_au(&mut self, ts: u32) -> (Vec<u8>, bool, u64) {
        if let Some(p) = self.pending.take() {
            if !p.is_empty() {
                self.obus.push(p);
            }
        }
        let obus = std::mem::take(&mut self.obus);
        let key = self.keyframe;
        self.keyframe = false;
        self.total_bytes = 0;
        let mut out = Vec::new();
        out.extend_from_slice(&video_codec::AV1_TEMPORAL_DELIMITER);
        for el in &obus {
            if let Some(obu) = video_codec::av1_rtp_element_to_obu(el) {
                out.extend_from_slice(&obu);
            }
        }
        (out, key, ts as u64)
    }
}

enum VideoDepacketizer {
    H264(Depacketizer),
    Av1(Av1Depacketizer),
}

impl VideoDepacketizer {
    fn new(codec: VideoCodec) -> Self {
        match codec {
            VideoCodec::H264 => VideoDepacketizer::H264(Depacketizer::default()),
            VideoCodec::Av1 => VideoDepacketizer::Av1(Av1Depacketizer::default()),
        }
    }

    fn push(&mut self, ts: u32, marker: bool, payload: &[u8]) -> Option<(Vec<u8>, bool, u64)> {
        match self {
            VideoDepacketizer::H264(d) => d.push(ts, marker, payload),
            VideoDepacketizer::Av1(d) => d.push(ts, marker, payload),
        }
    }
}

fn packetize_h264(annexb: &[u8]) -> Vec<(Vec<u8>, bool)> {
    let nals = video_codec::nals_from_annexb(annexb);
    let mut packets: Vec<(Vec<u8>, bool)> = Vec::new();
    for nal in nals {
        if nal.is_empty() {
            continue;
        }
        if nal.len() <= VIDEO_MTU_PAYLOAD {
            packets.push((nal, false));
        } else {
            let indicator = (nal[0] & 0xe0) | 28;
            let nal_type = nal[0] & 0x1f;
            let body = &nal[1..];
            let mut offset = 0;
            while offset < body.len() {
                let end = (offset + VIDEO_MTU_PAYLOAD).min(body.len());
                let start = offset == 0;
                let last = end == body.len();
                let mut pkt = Vec::with_capacity(2 + end - offset);
                pkt.push(indicator);
                let mut fu = nal_type;
                if start {
                    fu |= 0x80;
                }
                if last {
                    fu |= 0x40;
                }
                pkt.push(fu);
                pkt.extend_from_slice(&body[offset..end]);
                packets.push((pkt, false));
                offset = end;
            }
        }
    }
    if let Some(last) = packets.last_mut() {
        last.1 = true;
    }
    packets
}

/// Packetizes an AV1 OBU temporal unit using the AV1 RTP payload format
/// (aggregation header, one OBU element per packet, fragments for large OBUs).
fn packetize_av1(data: &[u8], keyframe: bool) -> Vec<(Vec<u8>, bool)> {
    let mut elements: Vec<Vec<u8>> = Vec::new();
    for obu in video_codec::av1_parse_obus(data) {
        let typ = video_codec::av1_obu_type(obu);
        // Temporal delimiter, tile list and padding are not sent over RTP.
        if matches!(typ, 2 | 8 | 15) {
            continue;
        }
        if let Some(el) = video_codec::av1_obu_to_rtp_element(obu) {
            if !el.is_empty() {
                elements.push(el);
            }
        }
    }
    let mut packets: Vec<(Vec<u8>, bool)> = Vec::new();
    if elements.is_empty() {
        return packets;
    }
    let first_is_seq = elements[0]
        .first()
        .map(|b| ((b >> 3) & 0x0f) == 1)
        .unwrap_or(false);
    let n_flag = if keyframe && first_is_seq { 0x08u8 } else { 0 };
    const MAX_ELEMENT: usize = VIDEO_MTU_PAYLOAD - 1;
    for (i, el) in elements.iter().enumerate() {
        let is_first_element = i == 0;
        if el.len() <= MAX_ELEMENT {
            let mut pkt = Vec::with_capacity(el.len() + 1);
            // W = 1 OBU element (no length field), Z = 0, Y = 0.
            pkt.push(0x10 | if is_first_element { n_flag } else { 0 });
            pkt.extend_from_slice(el);
            packets.push((pkt, false));
        } else {
            let mut offset = 0usize;
            let mut first_fragment = true;
            while offset < el.len() {
                let end = (offset + MAX_ELEMENT).min(el.len());
                let start_of_frag = offset == 0;
                let last_frag = end == el.len();
                let mut agg = 0x10u8; // W = 1 element
                if !start_of_frag {
                    agg |= 0x80; // Z: continuation of previous OBU fragment
                }
                if !last_frag {
                    agg |= 0x40; // Y: continues in the next packet
                }
                if first_fragment && is_first_element {
                    agg |= n_flag;
                }
                let mut pkt = Vec::with_capacity(1 + end - offset);
                pkt.push(agg);
                pkt.extend_from_slice(&el[offset..end]);
                packets.push((pkt, false));
                offset = end;
                first_fragment = false;
            }
        }
    }
    if let Some(last) = packets.last_mut() {
        last.1 = true;
    }
    packets
}

#[derive(Default)]
struct StreamAccum {
    label: String,
    bytes: u64,
    packets: u64,
    bitrate_bps: u64,
    last_at: Option<Instant>,
    last_bytes: u64,
    loss_pct: Option<f32>,
    rtt_ms: Option<f32>,
    nacks: u64,
    plis: u64,
    firs: u64,
}

struct TransportAccum {
    stats: VoiceTransportStats,
    streams: HashMap<String, StreamAccum>,
    last_at: Option<Instant>,
    last_sent: u64,
    last_received: u64,
}

impl TransportAccum {
    fn new(role: &str) -> Self {
        Self {
            stats: VoiceTransportStats {
                role: role.to_string(),
                state: tr!("opretter", "creating").to_string(),
                ice: tr!("afventer", "waiting").to_string(),
                dtls: tr!("afventer", "waiting").to_string(),
                ..Default::default()
            },
            streams: HashMap::new(),
            last_at: None,
            last_sent: 0,
            last_received: 0,
        }
    }

    fn snapshot(&self) -> VoiceTransportStats {
        let mut out = self.stats.clone();
        out.streams = self
            .streams
            .values()
            .map(|s| VoiceStreamStats {
                label: s.label.clone(),
                bytes: s.bytes,
                packets: s.packets,
                bitrate_bps: s.bitrate_bps,
                loss_pct: s.loss_pct,
                rtt_ms: s.rtt_ms,
                nacks: s.nacks,
                plis: s.plis,
                firs: s.firs,
            })
            .collect();
        out.streams.sort_by(|a, b| a.label.cmp(&b.label));
        out
    }
}

/// True while ICE is connected and media can flow.
fn ice_connected(state: str0m::IceConnectionState) -> bool {
    matches!(
        state,
        str0m::IceConnectionState::Connected | str0m::IceConnectionState::Completed
    )
}

/// True when ICE reports the connection as disconnected. It may still
/// recover within the grace period, so callers wait before giving up.
fn ice_down(state: str0m::IceConnectionState) -> bool {
    matches!(state, str0m::IceConnectionState::Disconnected)
}

/// True when a transport has been down for at least `grace`.
fn ice_down_expired(down_since: Option<Instant>, now: Instant, grace: Duration) -> bool {
    down_since.is_some_and(|t| now.saturating_duration_since(t) >= grace)
}

fn ice_label(state: str0m::IceConnectionState) -> String {
    match format!("{state:?}").as_str() {
        "New" => tr!("ny", "new"),
        "Checking" => tr!("tjekker", "checking"),
        "Connected" | "Completed" => tr!("forbundet", "connected"),
        "Disconnected" => tr!("afbrudt", "disconnected"),
        "Failed" => tr!("fejlet", "failed"),
        "Closed" => tr!("lukket", "closed"),
        _ => tr!("ukendt", "unknown"),
    }
    .to_string()
}

fn mid_label(mid: &Mid, egress: bool) -> String {
    let id = mid.to_string();
    if egress {
        match id.as_str() {
            MID_AUDIO => "Mikrofon".to_string(),
            MID_VIDEO => "Skærmdeling".to_string(),
            MID_WEBCAM => "Kamera".to_string(),
            MID_SCREEN_AUDIO => "Skærmlyd".to_string(),
            other => format!("Medie {other}"),
        }
    } else {
        match id.as_str() {
            MID_AUDIO => "Modtaget lyd".to_string(),
            MID_VIDEO => "Modtaget video".to_string(),
            other => format!("Modtaget medie {other}"),
        }
    }
}

fn apply_peer_stats(acc: &mut TransportAccum, s: &str0m::stats::PeerStats) {
    let elapsed = acc
        .last_at
        .map(|t| s.timestamp.saturating_duration_since(t).as_secs_f64())
        .unwrap_or(0.0);
    if elapsed > 0.2 {
        acc.stats.bitrate_sent_bps =
            ((s.peer_bytes_tx.saturating_sub(acc.last_sent)) as f64 * 8.0 / elapsed) as u64;
        acc.stats.bitrate_received_bps =
            ((s.peer_bytes_rx.saturating_sub(acc.last_received)) as f64 * 8.0 / elapsed) as u64;
    }
    acc.last_at = Some(s.timestamp);
    acc.last_sent = s.peer_bytes_tx;
    acc.last_received = s.peer_bytes_rx;
    acc.stats.bytes_sent = s.peer_bytes_tx;
    acc.stats.bytes_received = s.peer_bytes_rx;
    acc.stats.rtt_ms = s
        .rtt
        .or_else(|| {
            s.selected_candidate_pair
                .as_ref()
                .and_then(|p| p.current_round_trip_time)
        })
        .map(|d| d.as_secs_f32() * 1000.0);
    acc.stats.loss_sent_pct = s.egress_loss_fraction.map(|f| (f * 100.0).max(0.0));
    acc.stats.loss_received_pct = s.ingress_loss_fraction.map(|f| (f * 100.0).max(0.0));
    acc.stats.available_out_bps = s.bwe_tx.map(|b| b.as_u64());
    if let Some(pair) = &s.selected_candidate_pair {
        acc.stats.local_addr = Some(pair.local.addr.to_string());
        acc.stats.remote_addr = Some(pair.remote.addr.to_string());
        acc.stats.protocol = Some(
            match pair.protocol {
                Protocol::Udp => "UDP",
                Protocol::Tcp | Protocol::SslTcp | Protocol::Tls => "TCP",
            }
            .to_string(),
        );
    }
}

fn apply_egress(acc: &mut TransportAccum, s: &str0m::stats::MediaEgressStats) {
    let label = mid_label(&s.mid, true);
    let stream = acc
        .streams
        .entry(label.clone())
        .or_insert_with(|| StreamAccum {
            label,
            ..Default::default()
        });
    let elapsed = stream
        .last_at
        .map(|t| s.timestamp.saturating_duration_since(t).as_secs_f64())
        .unwrap_or(0.0);
    if elapsed > 0.2 {
        stream.bitrate_bps = ((s.bytes.saturating_sub(stream.last_bytes)) as f64 * 8.0 / elapsed) as u64;
    }
    stream.last_at = Some(s.timestamp);
    stream.last_bytes = s.bytes;
    stream.bytes = s.bytes;
    stream.packets = s.packets;
    stream.loss_pct = s.loss.map(|f| (f * 100.0).max(0.0));
    stream.rtt_ms = s.rtt.map(|d| d.as_secs_f32() * 1000.0);
    stream.nacks = s.nacks;
    stream.plis = s.plis;
    stream.firs = s.firs;
}

fn apply_ingress(acc: &mut TransportAccum, s: &str0m::stats::MediaIngressStats) {
    let label = mid_label(&s.mid, false);
    let stream = acc
        .streams
        .entry(label.clone())
        .or_insert_with(|| StreamAccum {
            label,
            ..Default::default()
        });
    let elapsed = stream
        .last_at
        .map(|t| s.timestamp.saturating_duration_since(t).as_secs_f64())
        .unwrap_or(0.0);
    if elapsed > 0.2 {
        stream.bitrate_bps = ((s.bytes.saturating_sub(stream.last_bytes)) as f64 * 8.0 / elapsed) as u64;
    }
    stream.last_at = Some(s.timestamp);
    stream.last_bytes = s.bytes;
    stream.bytes = s.bytes;
    stream.packets = s.packets;
    stream.loss_pct = s.loss.map(|f| (f * 100.0).max(0.0));
    stream.rtt_ms = s.rtt.map(|d| d.as_secs_f32() * 1000.0);
    stream.nacks = s.nacks;
    stream.plis = s.plis;
    stream.firs = s.firs;
}

enum DecodeMsg {
    Frame {
        key: String,
        codec: VideoCodec,
        data: Vec<u8>,
        pts: u64,
    },
    Close {
        key: String,
    },
}

fn media_thread(
    mut producer: Peer,
    mut consumer: Peer,
    media_rx: std_mpsc::Receiver<MediaMsg>,
    ev_tx: mpsc::Sender<EngineEvent>,
    ssrc_audio: u32,
    decode_tx: std_mpsc::SyncSender<DecodeMsg>,
    output_device: Option<String>,
    initial_sound_muted: bool,
    force_screen_key: Arc<AtomicBool>,
    force_camera_key: Arc<AtomicBool>,
    adaptive: AdaptiveBitrate,
) {
    let player: Option<AudioPlayer> = match AudioPlayer::new(output_device) {
        Ok(p) => {
            p.set_muted(initial_sound_muted);
            Some(p)
        }
        Err(e) => {
            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("højttaler: {e}", "speaker: {e}")));
            None
        }
    };

    let mut rx_map: HashMap<u32, RxKind> = HashMap::new();
    let mut rx_by_key: HashMap<String, u32> = HashMap::new();
    let mut depackets: HashMap<String, VideoDepacketizer> = HashMap::new();
    let mut need_key: HashMap<String, Instant> = HashMap::new();

    let mut audio_tx_state: HashMap<u32, (u64, u32)> = HashMap::new();
    let mut video_tx_state: HashMap<u32, (u64, u32)> = HashMap::new();
    let mut producer_acc = TransportAccum::new(tr!("Producent-transport", "Producer transport"));
    let mut consumer_acc = TransportAccum::new(tr!("Forbruger-transport", "Consumer transport"));
    let mut stats_dirty = false;
    let mut last_stats_emit: Option<Instant> = None;
    let mut stop = false;
    let mut events: Vec<Event> = Vec::new();
    let mut producer_pump_failed = false;
    let mut consumer_pump_failed = false;
    // When each transport started failing ICE; reported once after a grace period.
    let mut producer_down_since: Option<Instant> = None;
    let mut consumer_down_since: Option<Instant> = None;
    let mut connection_lost = false;

    while !stop {
        if let Some(p) = &player {
            if let Some(err) = p.take_error() {
                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("højttaler: {err}", "speaker: {err}")));
            }
        }
        let mut first = match media_rx.recv_timeout(Duration::from_millis(8)) {
            Ok(msg) => Some(msg),
            Err(std_mpsc::RecvTimeoutError::Timeout) => None,
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        };
        loop {
            let msg = match first.take() {
                Some(msg) => msg,
                None => match media_rx.try_recv() {
                    Ok(msg) => msg,
                    Err(std_mpsc::TryRecvError::Empty) => break,
                    Err(std_mpsc::TryRecvError::Disconnected) => {
                        stop = true;
                        break;
                    }
                },
            };
            match msg {
                    MediaMsg::AudioTx { ssrc, payload } => {
                        let now = Instant::now();
                        let (mut seq, ts) = audio_tx_state
                            .get(&ssrc)
                            .copied()
                            .unwrap_or((1000 + (ssrc as u64 % 1000), 0));
                        {
                            let mut api = producer.rtc.direct_api();
                            if let Some(tx) = api.stream_tx(&Ssrc::from(ssrc)) {
                                tx.write_rtp(RtpWrite::new(
                                    Pt::from(PT_OPUS),
                                    SeqNo::from(seq),
                                    ts,
                                    now,
                                    payload,
                                ));
                            }
                        }
                        audio_tx_state.insert(ssrc, (seq + 1, ts.wrapping_add(960)));
                    }
                    MediaMsg::VideoTx {
                        ssrc,
                        data,
                        fps,
                        codec,
                        keyframe,
                    } => {
                        let packets = match codec {
                            VideoCodec::H264 => packetize_h264(&data),
                            VideoCodec::Av1 => packetize_av1(&data, keyframe),
                        };
                        let pt = match codec {
                            VideoCodec::H264 => PT_H264_BASELINE,
                            VideoCodec::Av1 => PT_AV1,
                        };
                        let now = Instant::now();
                        let (mut seq, time) = video_tx_state
                            .get(&ssrc)
                            .copied()
                            .unwrap_or((2000 + (ssrc as u64 % 1000), 0));
                        {
                            let mut api = producer.rtc.direct_api();
                            if let Some(tx) = api.stream_tx(&Ssrc::from(ssrc)) {
                                for (payload, marker) in packets {
                                    tx.write_rtp(
                                        RtpWrite::new(
                                            Pt::from(pt),
                                            SeqNo::from(seq),
                                            time,
                                            now,
                                            payload,
                                        )
                                        .marker(marker),
                                    );
                                    seq += 1;
                                }
                            }
                        }
                        let next_ts = time.wrapping_add(90_000 / fps.max(1));
                        video_tx_state.insert(ssrc, (seq, next_ts));
                    }
                    MediaMsg::AddRx { ssrc, kind } => {
                        let mid: Mid = match kind {
                            RxKind::Audio(_) => MID_AUDIO.into(),
                            RxKind::Video(_, _) => MID_VIDEO.into(),
                        };
                        {
                            let mut api = consumer.rtc.direct_api();
                            api.expect_stream_rx(Ssrc::from(ssrc), None, mid, None);
                        }
                        rx_map.insert(ssrc, kind.clone());
                        if let RxKind::Video(key, _) = &kind {
                            rx_by_key.insert(key.clone(), ssrc);
                            consumer
                                .rtc
                                .direct_api()
                                .send_pli_feedback(Ssrc::from(900_001u32), Ssrc::from(ssrc));
                            need_key.insert(key.clone(), Instant::now());
                        }
                    }
                    MediaMsg::RemoveRx { key } => {
                        if let Some(ssrc) = rx_by_key.remove(&key) {
                            rx_map.remove(&ssrc);
                        }
                        need_key.remove(&key);
                        depackets.remove(&key);
                        let _ = decode_tx.try_send(DecodeMsg::Close { key: key.clone() });
                        if key.starts_with("screen:") || key.starts_with("video:") {
                            let _ = ev_tx.try_send(EngineEvent::VideoClosed { key });
                        }
                    }
                    MediaMsg::SetSoundMuted(muted) => {
                        if let Some(p) = &player {
                            p.set_muted(muted);
                        }
                    }
                    MediaMsg::SetStreamVolume { stream, volume } => {
                        if let Some(p) = &player {
                            p.set_stream_volume(&stream, volume);
                        }
                    }
                    MediaMsg::Stop => {
                        stop = true;
                        break;
                    }
            }
        }
        if stop {
            break;
        }

        let now = Instant::now();
        if let Err(e) = pump(&mut producer, now, &mut events) {
            if !producer_pump_failed {
                producer_pump_failed = true;
                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("producent-transport: {e}", "producer transport: {e}")));
            }
        } else {
            producer_pump_failed = false;
        }
        for ev in events.drain(..) {
            match ev {
                Event::PeerStats(s) => {
                    apply_peer_stats(&mut producer_acc, &s);
                    stats_dirty = true;
                }
                Event::MediaEgressStats(s) => {
                    apply_egress(&mut producer_acc, &s);
                    stats_dirty = true;
                }
                Event::EgressBitrateEstimate(kind) => {
                    // Viewers report how much the network can carry. Show it in
                    // the call stats and keep it for the capture threads; they
                    // clamp it to the chosen quality bitrate.
                    let estimate = match kind {
                        BweKind::Remb { estimate, .. } => estimate.as_u64(),
                        BweKind::Twcc { estimate, .. } => estimate.as_u64(),
                        _ => continue,
                    };
                    adaptive.set_estimate(estimate);
                    producer_acc.stats.available_out_bps = Some(estimate);
                    stats_dirty = true;
                }
                Event::IceConnectionStateChange(st) => {
                    producer_acc.stats.ice = ice_label(st);
                    if ice_connected(st) {
                        producer_down_since = None;
                    } else if ice_down(st) {
                        producer_down_since.get_or_insert_with(Instant::now);
                    }
                }
                Event::Connected => {
                    producer_acc.stats.state = tr!("forbundet", "connected").to_string();
                    producer_acc.stats.ice = tr!("forbundet", "connected").to_string();
                    producer_acc.stats.dtls = tr!("forbundet", "connected").to_string();
                    producer_down_since = None;
                }
                Event::Closed => {
                    producer_acc.stats.state = tr!("lukket", "closed").to_string();
                    producer_acc.stats.dtls = tr!("lukket", "closed").to_string();
                }
                Event::KeyframeRequest(req) => {
                    // A viewer asked for a fresh keyframe (RTCP PLI/FIR).
                    if req.mid == Mid::from(MID_VIDEO) {
                        force_screen_key.store(true, Ordering::Relaxed);
                    } else if req.mid == Mid::from(MID_WEBCAM) {
                        force_camera_key.store(true, Ordering::Relaxed);
                    }
                }
                _ => {}
            }
        }
        if let Err(e) = pump(&mut consumer, now, &mut events) {
            if !consumer_pump_failed {
                consumer_pump_failed = true;
                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("forbruger-transport: {e}", "consumer transport: {e}")));
            }
        } else {
            consumer_pump_failed = false;
        }
        for ev in events.drain(..) {
            match ev {
                Event::RtpPacket(pkt) => {
                    let ssrc = *pkt.header.ssrc;
                    if let Some(kind) = rx_map.get(&ssrc).cloned() {
                        match kind {
                            RxKind::Audio(stream) => {
                                if !pkt.payload.is_empty() {
                                    RX_AUDIO_PACKETS.fetch_add(1, Ordering::Relaxed);
                                    if stream.starts_with("screen_audio:") {
                                        RX_SCREEN_AUDIO_PACKETS.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                if let Some(p) = &player {
                                    p.push_opus_for(&stream, &pkt.payload);
                                }
                            }
                            RxKind::Video(key, codec) => {
                                let dep = depackets
                                    .entry(key.clone())
                                    .or_insert_with(|| VideoDepacketizer::new(codec));
                                if let Some((data, keyframe, pts)) =
                                    dep.push(pkt.header.timestamp, pkt.header.marker, &pkt.payload)
                                {
                                    let msg = DecodeMsg::Frame {
                                        key: key.clone(),
                                        codec,
                                        data,
                                        pts,
                                    };
                                    if decode_tx.try_send(msg).is_ok() {
                                        if keyframe {
                                            need_key.remove(&key);
                                        }
                                    } else {
                                        // A dropped frame leaves the decoder out of
                                        // sync: ask for a fresh keyframe soon.
                                        need_key.entry(key.clone()).or_insert_with(Instant::now);
                                    }
                                }
                            }
                        }
                    }
                }
                Event::PeerStats(s) => {
                    apply_peer_stats(&mut consumer_acc, &s);
                    stats_dirty = true;
                }
                Event::MediaIngressStats(s) => {
                    apply_ingress(&mut consumer_acc, &s);
                    stats_dirty = true;
                }
                Event::MediaEgressStats(s) => {
                    apply_egress(&mut consumer_acc, &s);
                    stats_dirty = true;
                }
                Event::IceConnectionStateChange(st) => {
                    consumer_acc.stats.ice = ice_label(st);
                    if ice_connected(st) {
                        consumer_down_since = None;
                    } else if ice_down(st) {
                        consumer_down_since.get_or_insert_with(Instant::now);
                    }
                }
                Event::Connected => {
                    consumer_acc.stats.state = tr!("forbundet", "connected").to_string();
                    consumer_acc.stats.ice = tr!("forbundet", "connected").to_string();
                    consumer_acc.stats.dtls = tr!("forbundet", "connected").to_string();
                    consumer_down_since = None;
                }
                Event::Closed => {
                    consumer_acc.stats.state = tr!("lukket", "closed").to_string();
                    consumer_acc.stats.dtls = tr!("lukket", "closed").to_string();
                }
                _ => {}
            }
        }
        // A network change or sleep leaves ICE Disconnected for good.
        // Report it once so the worker can join the voice channel again.
        if !connection_lost {
            let now = Instant::now();
            let grace = Duration::from_secs(6);
            if ice_down_expired(producer_down_since, now, grace)
                || ice_down_expired(consumer_down_since, now, grace)
            {
                connection_lost = true;
                let _ = ev_tx.try_send(EngineEvent::ConnectionLost);
            }
        }
        if stats_dirty
            && last_stats_emit.map_or(true, |t| t.elapsed() >= Duration::from_millis(700))
        {
            stats_dirty = false;
            last_stats_emit = Some(Instant::now());
            let snapshot = VoiceStats {
                producer: producer_acc.snapshot(),
                consumer: consumer_acc.snapshot(),
            };
            let _ = ev_tx.try_send(EngineEvent::Stats(snapshot));
        }

        // Repeat keyframe requests until a keyframe arrives.
        for (key, last) in need_key.iter_mut() {
            if last.elapsed() >= Duration::from_secs(2) {
                if let Some(ssrc) = rx_by_key.get(key) {
                    consumer
                        .rtc
                        .direct_api()
                        .send_pli_feedback(Ssrc::from(900_001u32), Ssrc::from(*ssrc));
                }
                *last = Instant::now();
            }
        }
    }
}

fn decode_thread(
    rx: std_mpsc::Receiver<DecodeMsg>,
    ev_tx: mpsc::Sender<EngineEvent>,
    hardware_acceleration: bool,
    gpu_name: &str,
    shared_frames: Option<SharedFrames>,
) {
    // One decoder per remote stream (e.g. screen and camera from the same
    // user must not share decoder state).
    let mut decoders: HashMap<String, H264Decoder> = HashMap::new();
    // A failed decoder is retried after a short pause instead of being cached
    // as permanently broken for the rest of the stream.
    let mut retry_at: HashMap<String, Instant> = HashMap::new();
    let mut err_reported = false;
    while let Ok(msg) = rx.recv() {
        let (key, codec, data, pts) = match msg {
            DecodeMsg::Close { key } => {
                decoders.remove(&key);
                retry_at.remove(&key);
                continue;
            }
            DecodeMsg::Frame {
                key,
                codec,
                data,
                pts,
            } => (key, codec, data, pts),
        };
        if !decoders.contains_key(&key) {
            if retry_at.get(&key).is_some_and(|t| Instant::now() < *t) {
                continue;
            }
            match H264Decoder::new_with_codec(codec, hardware_acceleration, Some(gpu_name)) {
                Ok(dec) => {
                    decoders.insert(key.clone(), dec);
                    retry_at.remove(&key);
                }
                Err(e) => {
                    retry_at.insert(key.clone(), Instant::now() + Duration::from_secs(3));
                    if !err_reported {
                        err_reported = true;
                        let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                            "video-afkoder ({}): {e}", "video decoder ({}): {e}",
                            codec.label()
                        )));
                    }
                    continue;
                }
            }
        }
        if let Some(dec) = decoders.get_mut(&key) {
            match dec.decode(&data, pts) {
                Ok(decoded) => {
                    err_reported = false;
                    for f in decoded {
                        let rgba = Arc::new(f.rgba);
                        if let Some(shared) = shared_frames.as_ref() {
                            store_frame(shared, key.clone(), f.width, f.height, rgba);
                        } else {
                            let _ = ev_tx.try_send(EngineEvent::VideoFrame {
                                key: key.clone(),
                                width: f.width,
                                height: f.height,
                                rgba,
                            });
                        }
                    }
                }
                Err(e) => {
                    if !err_reported {
                        err_reported = true;
                        let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                            "video-afkodning ({}): {e}", "video decoding ({}): {e}",
                            codec.label()
                        )));
                    }
                }
            }
        }
    }
}

fn capture_thread(
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    media_tx: std_mpsc::Sender<MediaMsg>,
    ev_tx: mpsc::Sender<EngineEvent>,
    ssrc: u32,
    quality: ScreenQuality,
    target: video_codec::CaptureTarget,
    codec: VideoCodec,
    hardware_acceleration: bool,
    gpu_name: &str,
    force_key: Arc<AtomicBool>,
    shared_frames: Option<SharedFrames>,
    adaptive: AdaptiveBitrate,
    degradation: ScreenDegradation,
) {
    let (max_w, max_h) = quality.max_size();
    let fps = quality.fps();
    // Current capture size and frame rate. They start at the chosen quality and
    // are lowered in steps by the adaptive degradation plan.
    let mut cur_w = max_w;
    let mut cur_h = max_h;
    let mut cur_fps = fps;
    let mut last_degrade_check = Instant::now();
    let mut grabber = match video_codec::CaptureGrabber::new_for_target(target) {
        Ok(g) => g,
        Err(e) => {
            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("skærmoptagelse: {e}", "screen capture: {e}")));
            failed.store(true, Ordering::Relaxed);
            return;
        }
    };
    let mut encoder: Option<H264Encoder> = None;
    let mut last_nv12: Option<(Vec<u8>, u32, u32)> = None;
    let mut frame_index: u32 = 0;
    let mut err_reported = false;
    let mut last_bitrate_check = Instant::now();
    let keyframe_interval = Duration::from_secs(2);
    let mut last_key: Option<Instant> = None;
    let preview_interval = Duration::from_millis(66);
    let mut last_preview = Instant::now()
        .checked_sub(preview_interval)
        .unwrap_or_else(Instant::now);
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let started = Instant::now();
        if last_degrade_check.elapsed() >= Duration::from_millis(1000) {
            last_degrade_check = Instant::now();
            // Without adaptive mode there is no budget, so the plan returns to
            // the chosen quality (this also restores a reduced share).
            let budget = if adaptive.enabled() {
                adaptive.budget(VideoStream::Screen, quality.bitrate())
            } else {
                None
            };
            let (w, h, f) = screen_degradation_plan(
                degradation,
                max_w,
                max_h,
                fps,
                quality.bitrate(),
                budget,
            );
            if (w, h, f) != (cur_w, cur_h, cur_fps) {
                cur_w = w;
                cur_h = h;
                cur_fps = f;
                // A new size or frame rate needs a fresh encoder and a keyframe.
                encoder = None;
            }
        }
        let want_preview = last_preview.elapsed() >= preview_interval;
        let mut new_frame = false;
        match grabber.capture_video(cur_w, cur_h, want_preview) {
            Ok(Some(cap)) => {
                new_frame = true;
                if let Some((_, lw, lh)) = &last_nv12 {
                    if (*lw, *lh) != (cap.width, cap.height) {
                        encoder = None;
                    }
                }
                if let Some((prev, pw, ph)) = cap.preview {
                    last_preview = Instant::now();
                    if let Some(shared) = shared_frames.as_ref() {
                        store_frame(shared, "own-screen".to_string(), pw, ph, prev);
                    } else {
                        let _ = ev_tx.try_send(EngineEvent::VideoFrame {
                            key: "own-screen".to_string(),
                            width: pw,
                            height: ph,
                            rgba: prev,
                        });
                    }
                }
                last_nv12 = Some((cap.nv12, cap.width, cap.height));
            }
            Ok(None) => {}
            Err(e) => {
                if !err_reported {
                    err_reported = true;
                    let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("skærmoptagelse: {e}", "screen capture: {e}")));
                }
                thread::sleep(Duration::from_millis(200));
                // DXGI loses access when the screen locks, UAC opens, the
                // resolution changes or the PC wakes from sleep. The old
                // grabber cannot be reused, so rebuild it and keep sharing.
                if e.contains("mistet") {
                    if let Ok(g) = video_codec::CaptureGrabber::new_for_target(target) {
                        grabber = g;
                        encoder = None;
                        last_nv12 = None;
                    }
                }
                continue;
            }
        }
        // Only encode when the screen changed. A static screen still gets a
        // periodic keyframe so new viewers can start watching.
        let ready = last_nv12.is_some();
        let mut retune_key = false;
        let mut rebuilt = false;
        if ready {
            // (Re)build the encoder when it is missing: after a size or frame
            // rate change, or when the degradation plan lowers or restores the
            // share. It is rebuilt from the last captured frame, so a static
            // screen keeps sending keyframes without waiting for a change.
            if encoder.is_none() {
                if let Some((_, w, h)) = last_nv12.as_ref() {
                    let bitrate = if adaptive.enabled() {
                        adaptive_bitrate_target(
                            quality.bitrate(),
                            ADAPTIVE_MIN_SCREEN_BPS,
                            adaptive.budget(VideoStream::Screen, quality.bitrate()),
                        )
                    } else {
                        quality.bitrate()
                    };
                    match H264Encoder::new_with_codec(
                        codec,
                        *w,
                        *h,
                        cur_fps,
                        bitrate,
                        hardware_acceleration,
                        Some(gpu_name),
                    ) {
                        Ok(e) => {
                            encoder = Some(e);
                            rebuilt = true;
                        }
                        Err(e) => {
                            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                "video-koder: {e}",
                                "video encoder: {e}"
                            )));
                            failed.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
            }
            if let Some(enc) = encoder.as_mut() {
                retune_key = retune_encoder(
                    enc,
                    &adaptive,
                    VideoStream::Screen,
                    quality.bitrate(),
                    ADAPTIVE_MIN_SCREEN_BPS,
                    &mut last_bitrate_check,
                );
            }
        }
        let forced_key =
            ready && (force_key.swap(false, Ordering::Relaxed) || retune_key || rebuilt);
        let key_due = forced_key || last_key.map_or(true, |t| t.elapsed() >= keyframe_interval);
        if new_frame || key_due {
            if let Some((nv12, _w, _h)) = last_nv12.as_ref() {
                if let Some(enc) = encoder.as_mut() {
                    let keyframe_every = (cur_fps * 2).max(1);
                    let force_keyframe =
                        forced_key || (new_frame && frame_index % keyframe_every == 0) || key_due;
                    match enc.encode_nv12(nv12, force_keyframe) {
                        Ok(aus) => {
                            err_reported = false;
                            if aus.iter().any(|au| au.keyframe) {
                                last_key = Some(Instant::now());
                            }
                            for au in aus {
                                let _ = media_tx.send(MediaMsg::VideoTx {
                                    ssrc,
                                    data: au.data,
                                    fps: cur_fps,
                                    codec,
                                    keyframe: au.keyframe,
                                });
                            }
                        }
                        Err(e) => {
                            if !err_reported {
                                err_reported = true;
                                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                    "video-kodning: {e}", "video encoding: {e}"
                                )));
                            }
                        }
                    }
                    frame_index = frame_index.wrapping_add(1);
                }
            }
        }
        // Microseconds so 60 fps is 16666 µs, not 16 ms (which would send at
        // 62.5 fps and drift away from the 60 fps RTP timestamps).
        let target = Duration::from_micros(1_000_000 / cur_fps.max(1) as u64);
        let elapsed = started.elapsed();
        if elapsed < target {
            thread::sleep(target - elapsed);
        }
    }
}

fn camera_thread(
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    media_tx: std_mpsc::Sender<MediaMsg>,
    ev_tx: mpsc::Sender<EngineEvent>,
    ssrc: u32,
    device_index: usize,
    width: u32,
    height: u32,
    fps: u32,
    hardware_acceleration: bool,
    gpu_name: &str,
    force_key: Arc<AtomicBool>,
    shared_frames: Option<SharedFrames>,
    adaptive: AdaptiveBitrate,
) {
    let fps = fps.max(1);
    let mut camera = match video_codec::CameraCapture::new_with_index(device_index, width, height, fps) {
        Ok(c) => c,
        Err(e) => {
            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("kamera: {e}", "camera: {e}")));
            failed.store(true, Ordering::Relaxed);
            return;
        }
    };
    let (w, h) = camera.dimensions();
    let mut encoder = match H264Encoder::new_with_hardware_gpu(
        w,
        h,
        fps.max(1),
        CAMERA_BITRATE,
        hardware_acceleration,
        Some(gpu_name),
    ) {
        Ok(e) => e,
        Err(e) => {
            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("video-koder: {e}", "video encoder: {e}")));
            failed.store(true, Ordering::Relaxed);
            return;
        }
    };
    let mut frame_index: u32 = 0;
    let mut err_reported = false;
    let mut last_bitrate_check = Instant::now();
    let mut retune_key = false;
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        match camera.read_frame() {
            Ok(Some((rgba, rw, rh))) => {
                err_reported = false;
                let rgba = Arc::new(rgba);
                if let Some(shared) = shared_frames.as_ref() {
                    store_frame(shared, "own-camera".to_string(), rw, rh, rgba.clone());
                } else {
                    let _ = ev_tx.try_send(EngineEvent::VideoFrame {
                        key: "own-camera".to_string(),
                        width: rw,
                        height: rh,
                        rgba: rgba.clone(),
                    });
                }
                if retune_encoder(
                    &mut encoder,
                    &adaptive,
                    VideoStream::Camera,
                    CAMERA_BITRATE,
                    ADAPTIVE_MIN_CAMERA_BPS,
                    &mut last_bitrate_check,
                ) {
                    retune_key = true;
                }
                let force_keyframe = retune_key
                    || force_key.swap(false, Ordering::Relaxed)
                    || frame_index % (fps * 2) == 0;
                retune_key = false;
                match encoder.encode(&rgba, rw, rh, force_keyframe) {
                    Ok(aus) => {
                        for au in aus {
                            let _ = media_tx.send(MediaMsg::VideoTx {
                                ssrc,
                                data: au.data,
                                fps,
                                codec: VideoCodec::H264,
                                keyframe: au.keyframe,
                            });
                        }
                    }
                    Err(e) => {
                        if !err_reported {
                            err_reported = true;
                            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                "kamera-kodning: {e}", "camera encoding: {e}"
                            )));
                        }
                    }
                }
                frame_index = frame_index.wrapping_add(1);
            }
            Ok(None) => {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) => {
                if !err_reported {
                    let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("kamera: {e}", "camera: {e}")));
                }
                failed.store(true, Ordering::Relaxed);
                return;
            }
        }
        let target = Duration::from_micros(1_000_000 / fps as u64);
        let elapsed = started.elapsed();
        if elapsed < target {
            thread::sleep(target - elapsed);
        }
    }
}

// ---------------------------------------------------------------------------
// Signaling / orchestration
// ---------------------------------------------------------------------------

fn rand_u32(seed: u64) -> u32 {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(seed);
    let mut x = t ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51afd7ed558ccd);
    x ^= x >> 33;
    (x as u32).max(1)
}

fn rtp_capabilities() -> Value {
    let fb = json!([
        {"type": "nack"},
        {"type": "nack", "parameter": "pli"},
        {"type": "ccm", "parameter": "fir"},
        {"type": "goog-remb"}
    ]);
    json!({
        "codecs": [
            {
                "kind": "audio",
                "mimeType": "audio/opus",
                "preferredPayloadType": 112,
                "clockRate": 48000,
                "channels": 2,
                "parameters": {
                    "useinbandfec": 1, "usedtx": 1, "stereo": 1, "sprop-stereo": 1,
                    "maxplaybackrate": 48000, "maxaveragebitrate": 128000
                },
                "rtcpFeedback": []
            },
            {
                "kind": "video",
                "mimeType": "video/H264",
                "preferredPayloadType": 102,
                "clockRate": 90000,
                "parameters": {"packetization-mode": 1, "profile-level-id": "42e033", "level-asymmetry-allowed": 1},
                "rtcpFeedback": fb
            },
            {
                "kind": "video",
                "mimeType": "video/H264",
                "preferredPayloadType": 103,
                "clockRate": 90000,
                "parameters": {"packetization-mode": 1, "profile-level-id": "640032", "level-asymmetry-allowed": 1},
                "rtcpFeedback": fb
            },
            {
                "kind": "video",
                "mimeType": "video/H264",
                "preferredPayloadType": 104,
                "clockRate": 90000,
                "parameters": {"packetization-mode": 1, "profile-level-id": "4d0032", "level-asymmetry-allowed": 1},
                "rtcpFeedback": fb
            },
            {
                "kind": "video",
                "mimeType": "video/AV1",
                "preferredPayloadType": 105,
                "clockRate": 90000,
                "parameters": {},
                "rtcpFeedback": fb
            }
        ],
        "headerExtensions": []
    })
}

fn audio_rtp_parameters(ssrc: u32, mid: &str, stereo: bool, bitrate_kbps: u32) -> Value {
    let stereo_flag = if stereo { 1 } else { 0 };
    let bitrate_kbps = crate::config::audio_bitrate_kbps(bitrate_kbps);
    json!({
        "mid": mid,
        "codecs": [{
            "kind": "audio",
            "mimeType": "audio/opus",
            "payloadType": 112,
            "clockRate": 48000,
            "channels": 2,
            "parameters": {
                "useinbandfec": 1, "usedtx": 0, "stereo": stereo_flag, "sprop-stereo": stereo_flag,
                "maxplaybackrate": 48000, "maxaveragebitrate": bitrate_kbps * 1000
            },
            "rtcpFeedback": []
        }],
        "headerExtensions": [],
        "encodings": [{ "ssrc": ssrc, "rtcp": { "cname": "sharkord" } }],
        "rtcp": { "cname": "sharkord", "reducedSize": true, "mux": true }
    })
}

fn video_rtp_parameters(ssrc: u32, mid: &str, codec: VideoCodec) -> Value {
    let fb = json!([
        {"type": "nack"},
        {"type": "nack", "parameter": "pli"},
        {"type": "ccm", "parameter": "fir"},
        {"type": "goog-remb"}
    ]);
    let codec_value = match codec {
        VideoCodec::H264 => json!({
            "kind": "video",
            "mimeType": "video/H264",
            "payloadType": 102,
            "clockRate": 90000,
            "parameters": {
                "packetization-mode": 1,
                "profile-level-id": "42e033",
                "level-asymmetry-allowed": 1
            },
            "rtcpFeedback": fb
        }),
        VideoCodec::Av1 => json!({
            "kind": "video",
            "mimeType": "video/AV1",
            "payloadType": 105,
            "clockRate": 90000,
            "parameters": {},
            "rtcpFeedback": fb
        }),
    };
    json!({
        "mid": mid,
        "codecs": [codec_value],
        "headerExtensions": [],
        "encodings": [{ "ssrc": ssrc, "rtcp": { "cname": "sharkord" } }],
        "rtcp": { "cname": "sharkord", "reducedSize": true, "mux": true }
    })
}

struct Consumed {
    #[allow(dead_code)]
    remote_id: i64,
    #[allow(dead_code)]
    kind: &'static str,
    failed: bool,
    retry_at: Instant,
}

async fn run(
    trpc: Arc<TrpcClient>,
    _own_user_id: i64,
    _channel_id: i64,
    server_hosts: Vec<std::net::IpAddr>,
    mic_device: Option<String>,
    output_device: Option<String>,
    hardware_acceleration: bool,
    adaptive_bitrate: bool,
    voice_options: VoiceOptions,
    mic_filters: audio_engine::MicFilterConfig,
    initial_mic_muted: bool,
    initial_sound_muted: bool,
    gpu_name: String,
    cancel: &AtomicBool,
    cmd_rx: &mut UnboundedReceiver<EngineCommand>,
    ev_tx: mpsc::Sender<EngineEvent>,
    frames: Option<SharedFrames>,
    connected: Arc<AtomicBool>,
) -> Result<(), String> {
    str0m::crypto::from_feature_flags().install_process_default();
    let _ = ev_tx.try_send(EngineEvent::Status(tr!("Forbinder stemme...", "Connecting voice...").to_string()));

    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    let pparams = trpc
        .mutate("voice.createProducerTransport", None)
        .await
        .map_err(|e| tr_fmt!("producent-transport: {e}", "producer transport: {e}"))?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    let cparams = trpc
        .mutate("voice.createConsumerTransport", None)
        .await
        .map_err(|e| tr_fmt!("forbruger-transport: {e}", "consumer transport: {e}"))?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }

    let (mut producer, dtls_p) = make_peer(&pparams, &server_hosts)?;
    let (mut consumer, dtls_c) = make_peer(&cparams, &server_hosts)?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }

    let ssrc_audio = rand_u32(0x1111_2222) | 1;
    let mut ssrc_video = rand_u32(0x3333_4444) | 1;
    if ssrc_video == ssrc_audio {
        ssrc_video ^= 0x0001_0000;
    }
    let mut ssrc_webcam = rand_u32(0x5555_6666) | 1;
    while ssrc_webcam == ssrc_audio || ssrc_webcam == ssrc_video {
        ssrc_webcam ^= 0x0002_0000;
    }
    let mut ssrc_screen_audio = rand_u32(0x7777_8888) | 1;
    while ssrc_screen_audio == ssrc_audio
        || ssrc_screen_audio == ssrc_video
        || ssrc_screen_audio == ssrc_webcam
    {
        ssrc_screen_audio ^= 0x0004_0000;
    }
    {
        let mut api = producer.rtc.direct_api();
        api.declare_stream_tx(Ssrc::from(ssrc_audio), None, MID_AUDIO.into(), None);
        api.declare_stream_tx(Ssrc::from(ssrc_video), None, MID_VIDEO.into(), None);
        api.declare_stream_tx(Ssrc::from(ssrc_webcam), None, MID_WEBCAM.into(), None);
        api.declare_stream_tx(
            Ssrc::from(ssrc_screen_audio),
            None,
            MID_SCREEN_AUDIO.into(),
            None,
        );
    }

    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    trpc.mutate(
        "voice.connectProducerTransport",
        Some(json!({ "dtlsParameters": dtls_p })),
    )
    .await
    .map_err(|e| tr_fmt!("forbind producent-transport: {e}", "connect producer transport: {e}"))?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    trpc.mutate(
        "voice.connectConsumerTransport",
        Some(json!({ "dtlsParameters": dtls_c })),
    )
    .await
    .map_err(|e| tr_fmt!("forbind forbruger-transport: {e}", "connect consumer transport: {e}"))?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }

    wait_both_connected(&mut producer, &mut consumer, cancel).await?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    connected.store(true, Ordering::Relaxed);
    let _ = ev_tx.try_send(EngineEvent::Status(tr!("Stemme forbundet", "Voice connected").to_string()));

    // Always publish the microphone stream.
    match trpc
        .mutate(
            "voice.produce",
            Some(json!({
                "transportId": pparams["id"],
                "kind": "audio",
                "rtpParameters": audio_rtp_parameters(
                    ssrc_audio,
                    MID_AUDIO,
                    voice_options.stereo_input,
                    voice_options.mic_bitrate_kbps,
                )
            })),
        )
        .await
    {
        Ok(_) => {}
        Err(e) => {
            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                "kunne ikke sende mikrofon: {e}", "could not send microphone: {e}"
            )));
        }
    }

    let (media_tx, media_rx) = std_mpsc::channel::<MediaMsg>();
    let (decode_tx, decode_rx) = std_mpsc::sync_channel::<DecodeMsg>(16);
    let decode_handle = thread::spawn({
        let ev = ev_tx.clone();
        let gpu = gpu_name.clone();
        let shared = frames.clone();
        move || decode_thread(decode_rx, ev, hardware_acceleration, &gpu, shared)
    });
    let force_screen_key = Arc::new(AtomicBool::new(false));
    let force_camera_key = Arc::new(AtomicBool::new(false));
    let adaptive = AdaptiveBitrate::new(adaptive_bitrate);
    let media_handle = thread::spawn({
        let ev = ev_tx.clone();
        let tx = media_tx.clone();
        let output_device = output_device.clone();
        let screen_key = force_screen_key.clone();
        let camera_key = force_camera_key.clone();
        let adaptive_media = adaptive.clone();
        move || {
            media_thread(
                producer,
                consumer,
                media_rx,
                ev,
                ssrc_audio,
                decode_tx,
                output_device,
                initial_sound_muted,
                screen_key,
                camera_key,
                adaptive_media,
            );
            drop(tx);
        }
    });

    // Microphone capture -> media loop.
    let (mic_tx, mic_rx) = std_mpsc::channel::<Vec<u8>>();
    let mic_options = audio_engine::MicEncodeOptions {
        bitrate_bps: crate::config::audio_bitrate_kbps(voice_options.mic_bitrate_kbps) * 1000,
        stereo: voice_options.stereo_input,
    };
    let mic_handle: Option<MicHandle> = match audio_engine::start_mic(
        mic_tx,
        mic_device,
        mic_filters,
        mic_options,
        initial_mic_muted,
    ) {
        Ok(h) => Some(h),
        Err(e) => {
            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("mikrofon: {e}", "microphone: {e}")));
            None
        }
    };
    {
        let tx = media_tx.clone();
        thread::spawn(move || {
            while let Ok(payload) = mic_rx.recv() {
                if tx
                    .send(MediaMsg::AudioTx {
                        ssrc: ssrc_audio,
                        payload,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    let mut consumed: HashMap<String, Consumed> = HashMap::new();
    let mut sharing_screen = false;
    let mut webcam = false;
    let mut screen_flags: Option<(Arc<AtomicBool>, Arc<AtomicBool>)> = None;
    let mut camera_flags: Option<(Arc<AtomicBool>, Arc<AtomicBool>)> = None;
    let mut screen_audio_handle: Option<ScreenAudioHandle> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(1000));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break; };
                match cmd {
                    EngineCommand::StartScreenShare { audio_pid, audio_enabled, quality, target, codec } => {
                        if sharing_screen {
                            continue;
                        }
                        match trpc
                            .mutate(
                                "voice.produce",
                                Some(json!({
                                    "transportId": pparams["id"],
                                    "kind": "screen",
                                    "rtpParameters": video_rtp_parameters(ssrc_video, MID_VIDEO, codec)
                                })),
                            )
                            .await
                        {
                            Ok(_) => {
                                let stop = Arc::new(AtomicBool::new(false));
                                let failed = Arc::new(AtomicBool::new(false));
                                screen_flags = Some((stop.clone(), failed.clone()));
                                let tx = media_tx.clone();
                                let ev = ev_tx.clone();
                                let gpu = gpu_name.clone();
                                let shared = frames.clone();
                                let force_key = force_screen_key.clone();
                                let adaptive_capture = adaptive.clone();
                                adaptive.screen_started(quality.bitrate());
                                thread::spawn(move || {
                                    capture_thread(
                                        stop,
                                        failed,
                                        tx,
                                        ev,
                                        ssrc_video,
                                        quality,
                                        target,
                                        codec,
                                        hardware_acceleration,
                                        &gpu,
                                        force_key,
                                        shared,
                                        adaptive_capture,
                                        voice_options.screen_degradation,
                                    )
                                });
                                sharing_screen = true;
                                // Screen audio: the whole system, or only the
                                // process tree of the chosen app/game.
                                if audio_enabled {
                                match trpc
                                    .mutate(
                                        "voice.produce",
                                        Some(json!({
                                            "transportId": pparams["id"],
                                            "kind": "screen_audio",
                                            "rtpParameters": audio_rtp_parameters(
                                                ssrc_screen_audio,
                                                MID_SCREEN_AUDIO,
                                                false,
                                                voice_options.screen_audio_bitrate_kbps,
                                            )
                                        })),
                                    )
                                    .await
                                {
                                    Ok(_) => {
                                        let (audio_tx, audio_rx) =
                                            std_mpsc::channel::<Vec<u8>>();
                                        match screen_audio::start_screen_audio(
                                            audio_pid,
                                            audio_tx,
                                            crate::config::audio_bitrate_kbps(
                                                voice_options.screen_audio_bitrate_kbps,
                                            ) * 1000,
                                        )
                                        {
                                            Ok(handle) => {
                                                screen_audio_handle = Some(handle);
                                                let tx = media_tx.clone();
                                                thread::spawn(move || {
                                                    while let Ok(payload) = audio_rx.recv() {
                                                        if tx
                                                            .send(MediaMsg::AudioTx {
                                                                ssrc: ssrc_screen_audio,
                                                                payload,
                                                            })
                                                            .is_err()
                                                        {
                                                            break;
                                                        }
                                                    }
                                                });
                                            }
                                            Err(e) => {
                                                let _ = trpc
                                                    .mutate(
                                                        "voice.closeProducer",
                                                        Some(json!({ "kind": "screen_audio" })),
                                                    )
                                                    .await;
                                                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                                    "skærmlyd: {e}", "screen audio: {e}"
                                                )));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                            "kunne ikke dele skærmlyd: {e}", "could not share screen audio: {e}"
                                        )));
                                    }
                                }
                                }
                                let _ = ev_tx.try_send(EngineEvent::State {
                                    sharing_screen: true,
                                    webcam,
                                });
                                let _ = ev_tx.try_send(EngineEvent::Status(tr!("Deler skærm", "Sharing screen").to_string()));
                            }
                            Err(e) => {
                                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                    "kunne ikke starte skærmdeling: {e}", "could not start screen share: {e}"
                                )));
                            }
                        }
                    }
                    EngineCommand::StopScreenShare => {
                        if !sharing_screen {
                            continue;
                        }
                        if let Some((stop, _)) = screen_flags.take() {
                            stop.store(true, Ordering::Relaxed);
                        }
                        if let Some(handle) = screen_audio_handle.take() {
                            handle.stop();
                        }
                        let _ = trpc
                            .mutate("voice.closeProducer", Some(json!({ "kind": "screen" })))
                            .await;
                        let _ = trpc
                            .mutate("voice.closeProducer", Some(json!({ "kind": "screen_audio" })))
                            .await;
                        sharing_screen = false;
                        adaptive.screen_stopped();
                        let _ = ev_tx.try_send(EngineEvent::VideoClosed {
                            key: "own-screen".to_string(),
                        });
                        let _ = ev_tx.try_send(EngineEvent::State {
                            sharing_screen: false,
                            webcam,
                        });
                        let _ = ev_tx.try_send(EngineEvent::Status(tr!("Stemme forbundet", "Voice connected").to_string()));
                    }
                    EngineCommand::StartCamera {
                        device_index,
                        width,
                        height,
                        fps,
                    } => {
                        if webcam {
                            continue;
                        }
                        match trpc
                            .mutate(
                                "voice.produce",
                                Some(json!({
                                    "transportId": pparams["id"],
                                    "kind": "video",
                                    "rtpParameters": video_rtp_parameters(ssrc_webcam, MID_WEBCAM, VideoCodec::H264)
                                })),
                            )
                            .await
                        {
                            Ok(_) => {
                                let stop = Arc::new(AtomicBool::new(false));
                                let failed = Arc::new(AtomicBool::new(false));
                                camera_flags = Some((stop.clone(), failed.clone()));
                                let tx = media_tx.clone();
                                let ev = ev_tx.clone();
                                let gpu = gpu_name.clone();
                                let shared = frames.clone();
                                let force_key = force_camera_key.clone();
                                let adaptive_camera = adaptive.clone();
                                adaptive.camera_started();
                                thread::spawn(move || {
                                    camera_thread(
                                        stop,
                                        failed,
                                        tx,
                                        ev,
                                        ssrc_webcam,
                                        device_index,
                                        width,
                                        height,
                                        fps,
                                        hardware_acceleration,
                                        &gpu,
                                        force_key,
                                        shared,
                                        adaptive_camera,
                                    )
                                });
                                webcam = true;
                                let _ = ev_tx.try_send(EngineEvent::State {
                                    sharing_screen,
                                    webcam: true,
                                });
                                let _ = ev_tx.try_send(EngineEvent::Status(tr!("Kamera tændt", "Camera on").to_string()));
                            }
                            Err(e) => {
                                let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                    "kunne ikke starte kamera: {e}", "could not start camera: {e}"
                                )));
                            }
                        }
                    }
                    EngineCommand::StopCamera => {
                        if !webcam {
                            continue;
                        }
                        if let Some((stop, _)) = camera_flags.take() {
                            stop.store(true, Ordering::Relaxed);
                        }
                        let _ = trpc
                            .mutate("voice.closeProducer", Some(json!({ "kind": "video" })))
                            .await;
                        webcam = false;
                        adaptive.camera_stopped();
                        let _ = ev_tx.try_send(EngineEvent::VideoClosed {
                            key: "own-camera".to_string(),
                        });
                        let _ = ev_tx.try_send(EngineEvent::State {
                            sharing_screen,
                            webcam: false,
                        });
                        let _ = ev_tx.try_send(EngineEvent::Status(tr!("Stemme forbundet", "Voice connected").to_string()));
                    }
                    EngineCommand::SetMicMuted(muted) => {
                        if let Some(h) = &mic_handle {
                            h.set_muted(muted);
                        }
                    }
                    EngineCommand::SetSoundMuted(muted) => {
                        let _ = media_tx.send(MediaMsg::SetSoundMuted(muted));
                    }
                    EngineCommand::SetMicFilters(filters) => {
                        if let Some(h) = &mic_handle {
                            h.set_filters(filters);
                        }
                    }
                    EngineCommand::SetAdaptiveBitrate(on) => {
                        adaptive.set_enabled(on);
                    }
                    EngineCommand::SetUserVolume { user_id, volume } => {
                        let _ = media_tx.send(MediaMsg::SetStreamVolume {
                            stream: format!("audio:{user_id}"),
                            volume,
                        });
                        let _ = media_tx.send(MediaMsg::SetStreamVolume {
                            stream: format!("screen_audio:{user_id}"),
                            volume,
                        });
                    }
                    EngineCommand::Shutdown => break,
                }
            }
            _ = tick.tick() => {
                if let Some(h) = &mic_handle {
                    if let Some(err) = h.take_error() {
                        let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!("mikrofon: {err}", "microphone: {err}")));
                    }
                }
                match trpc.query("voice.getProducers", None).await {
                    Ok(v) => {
                        let mut wanted: Vec<(String, &'static str, i64)> = Vec::new();
                        for (field, kind) in [
                            ("remoteAudioIds", "audio"),
                            ("remoteScreenIds", "screen"),
                            ("remoteScreenAudioIds", "screen_audio"),
                            ("remoteVideoIds", "video"),
                        ] {
                            if let Some(arr) = v[field].as_array() {
                                for id in arr.iter().filter_map(Value::as_i64) {
                                    wanted.push((format!("{kind}:{id}"), kind, id));
                                }
                            }
                        }
                        let wanted_keys: HashSet<String> =
                            wanted.iter().map(|(k, _, _)| k.clone()).collect();
                        let gone: Vec<String> = consumed
                            .keys()
                            .filter(|k| !wanted_keys.contains(*k))
                            .cloned()
                            .collect();
                        for key in gone {
                            consumed.remove(&key);
                            let _ = media_tx.send(MediaMsg::RemoveRx { key });
                        }
                        for (key, kind, remote_id) in wanted {
                            if let Some(c) = consumed.get_mut(&key) {
                                if c.failed && Instant::now() >= c.retry_at {
                                    c.failed = false;
                                } else {
                                    continue;
                                }
                            }
                            let caps = rtp_capabilities();
                            match trpc
                                .mutate(
                                    "voice.consume",
                                    Some(json!({
                                        "kind": kind,
                                        "remoteId": remote_id,
                                        "rtpCapabilities": caps,
                                        "paused": false
                                    })),
                                )
                                .await
                            {
                                Ok(res) => {
                                    let ssrc = res["consumerRtpParameters"]["encodings"][0]["ssrc"]
                                        .as_u64()
                                        .unwrap_or(0) as u32;
                                    if ssrc == 0 {
                                        let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                            "kunne ikke modtage {kind} fra bruger {remote_id}: mangler ssrc", "could not receive {kind} from user {remote_id}: missing ssrc"
                                        )));
                                        consumed.insert(
                                            key,
                                            Consumed {
                                                remote_id,
                                                kind,
                                                failed: true,
                                                retry_at: Instant::now() + Duration::from_secs(15),
                                            },
                                        );
                                        continue;
                                    }
                                    let rx_kind = if kind == "audio" || kind == "screen_audio" {
                                        RxKind::Audio(key.clone())
                                    } else {
                                        let mime = res["consumerRtpParameters"]["codecs"][0]
                                            ["mimeType"]
                                            .as_str()
                                            .unwrap_or("video/H264");
                                        let Some(vcodec) = VideoCodec::from_mime(mime) else {
                                            let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                                "kan ikke modtage {kind} fra bruger {remote_id}: ukendt videoformat {mime}", "cannot receive {kind} from user {remote_id}: unknown video format {mime}"
                                            )));
                                            consumed.insert(
                                                key,
                                                Consumed {
                                                    remote_id,
                                                    kind,
                                                    failed: true,
                                                    retry_at: Instant::now()
                                                        + Duration::from_secs(30),
                                                },
                                            );
                                            continue;
                                        };
                                        RxKind::Video(key.clone(), vcodec)
                                    };
                                    let _ = media_tx.send(MediaMsg::AddRx { ssrc, kind: rx_kind });
                                    consumed.insert(
                                        key,
                                        Consumed {
                                            remote_id,
                                            kind,
                                            failed: false,
                                            retry_at: Instant::now(),
                                        },
                                    );
                                }
                                Err(e) => {
                                    let first = !consumed.contains_key(&key);
                                    consumed.insert(
                                        key,
                                        Consumed {
                                            remote_id,
                                            kind,
                                            failed: true,
                                            retry_at: Instant::now() + Duration::from_secs(15),
                                        },
                                    );
                                    if first {
                                        let _ = ev_tx.try_send(EngineEvent::Error(tr_fmt!(
                                            "kunne ikke modtage {kind} fra bruger {remote_id}: {e}", "could not receive {kind} from user {remote_id}: {e}"
                                        )));
                                    }
                                }
                            }
                        }
                    }
                    Err(_) => {}
                }
                // Stop screen/camera if its capture thread failed (e.g. no camera).
                if sharing_screen
                    && screen_flags
                        .as_ref()
                        .map_or(false, |(_, failed)| failed.load(Ordering::Relaxed))
                {
                    if let Some((stop, _)) = screen_flags.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if let Some(handle) = screen_audio_handle.take() {
                        handle.stop();
                    }
                    let _ = trpc
                        .mutate("voice.closeProducer", Some(json!({ "kind": "screen" })))
                        .await;
                    let _ = trpc
                        .mutate("voice.closeProducer", Some(json!({ "kind": "screen_audio" })))
                        .await;
                    sharing_screen = false;
                    adaptive.screen_stopped();
                    let _ = ev_tx.try_send(EngineEvent::VideoClosed {
                        key: "own-screen".to_string(),
                    });
                    let _ = ev_tx.try_send(EngineEvent::State {
                        sharing_screen: false,
                        webcam,
                    });
                }
                if webcam
                    && camera_flags
                        .as_ref()
                        .map_or(false, |(_, failed)| failed.load(Ordering::Relaxed))
                {
                    if let Some((stop, _)) = camera_flags.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    let _ = trpc
                        .mutate("voice.closeProducer", Some(json!({ "kind": "video" })))
                        .await;
                    webcam = false;
                    adaptive.camera_stopped();
                    let _ = ev_tx.try_send(EngineEvent::VideoClosed {
                        key: "own-camera".to_string(),
                    });
                    let _ = ev_tx.try_send(EngineEvent::State {
                        sharing_screen,
                        webcam: false,
                    });
                }
            }
        }
    }

    if let Some((stop, _)) = screen_flags.take() {
        stop.store(true, Ordering::Relaxed);
    }
    if let Some(handle) = screen_audio_handle.take() {
        handle.stop();
    }
    if let Some((stop, _)) = camera_flags.take() {
        stop.store(true, Ordering::Relaxed);
    }
    adaptive.screen_stopped();
    adaptive.camera_stopped();
    if let Some(h) = &mic_handle {
        h.stop();
    }
    let _ = media_tx.send(MediaMsg::Stop);
    let _ = media_handle.join();
    let _ = decode_handle.join();
    Ok(())
}

#[cfg(test)]
mod rtp_tests {
    use super::*;

    #[test]
    fn ice_down_grace_is_respected() {
        let now = Instant::now();
        let grace = Duration::from_secs(6);
        assert!(!ice_down_expired(None, now, grace));
        assert!(!ice_down_expired(Some(now), now, grace));
        assert!(ice_down_expired(
            Some(now - Duration::from_secs(7)),
            now,
            grace
        ));
    }

    #[test]
    fn adaptive_bitrate_follows_estimate_with_floor_and_ceiling() {
        // No estimate or a high estimate keeps the chosen quality bitrate.
        assert_eq!(
            adaptive_bitrate_target(4_500_000, ADAPTIVE_MIN_SCREEN_BPS, None),
            4_500_000
        );
        assert_eq!(
            adaptive_bitrate_target(4_500_000, ADAPTIVE_MIN_SCREEN_BPS, Some(20_000_000)),
            4_500_000
        );
        // A lower estimate lowers the bitrate after room for audio:
        // (3_000_000 - 80_000) * 0.85 = 2_482_000.
        assert_eq!(
            adaptive_bitrate_target(4_500_000, ADAPTIVE_MIN_SCREEN_BPS, Some(3_000_000)),
            2_482_000
        );
        // It never drops below the floor nor above a custom ceiling below it.
        assert_eq!(
            adaptive_bitrate_target(4_500_000, ADAPTIVE_MIN_SCREEN_BPS, Some(100_000)),
            ADAPTIVE_MIN_SCREEN_BPS
        );
        assert_eq!(
            adaptive_bitrate_target(120_000, ADAPTIVE_MIN_SCREEN_BPS, Some(1_000)),
            120_000
        );
    }

    #[test]
    fn adaptive_bitrate_changes_with_hysteresis() {
        // Drops of 5 % or more apply at once; smaller drops are ignored.
        assert!(bitrate_should_change(4_000_000, 3_800_000));
        assert!(!bitrate_should_change(4_000_000, 3_900_000));
        // Increases need at least 15 %.
        assert!(!bitrate_should_change(1_000_000, 1_100_000));
        assert!(bitrate_should_change(1_000_000, 1_160_000));
        assert!(!bitrate_should_change(1_000_000, 1_000_000));
        // Full recovery from the floor back to the base bitrate is allowed.
        assert!(bitrate_should_change(250_000, 4_500_000));
    }

    #[test]
    fn adaptive_bitrate_splits_estimate_between_active_streams() {
        // One stream gets the whole estimate.
        assert_eq!(split_estimate(3_000_000, 4_500_000, None), 3_000_000);
        // Screen (4.5 Mbit) and camera (1.5 Mbit) share it 3:1.
        assert_eq!(
            split_estimate(3_000_000, 4_500_000, Some(1_500_000)),
            2_250_000
        );
        assert_eq!(
            split_estimate(3_000_000, 1_500_000, Some(4_500_000)),
            750_000
        );

        let adaptive = AdaptiveBitrate::new(true);
        adaptive.camera_started();
        assert_eq!(adaptive.estimate(), None);
        adaptive.set_estimate(3_000_000);
        // Only the camera is sending: it gets the whole estimate.
        assert_eq!(
            adaptive.budget(VideoStream::Camera, CAMERA_BITRATE),
            Some(3_000_000)
        );
        // The screen starts: the old estimate is dropped until viewers report again.
        adaptive.screen_started(4_500_000);
        assert_eq!(adaptive.estimate(), None);
        assert_eq!(adaptive.budget(VideoStream::Screen, 4_500_000), None);
        adaptive.set_estimate(3_000_000);
        assert_eq!(
            adaptive.budget(VideoStream::Screen, 4_500_000),
            Some(2_250_000)
        );
        assert_eq!(
            adaptive.budget(VideoStream::Camera, CAMERA_BITRATE),
            Some(750_000)
        );
        // When the screen stops, the camera gets the whole estimate again.
        adaptive.screen_stopped();
        assert_eq!(
            adaptive.budget(VideoStream::Camera, CAMERA_BITRATE),
            Some(3_000_000)
        );
        // A zero screen base splits nothing and must not divide by zero.
        adaptive.screen_started(0);
        adaptive.set_estimate(3_000_000);
        assert_eq!(
            adaptive.budget(VideoStream::Camera, CAMERA_BITRATE),
            Some(3_000_000)
        );
    }

    #[test]
    fn adaptive_bitrate_shared_state_toggles_and_resets() {
        let adaptive = AdaptiveBitrate::new(true);
        assert!(adaptive.enabled());
        assert_eq!(adaptive.estimate(), None);
        adaptive.set_estimate(1_500_000);
        assert_eq!(adaptive.estimate(), Some(1_500_000));
        adaptive.reset_estimate();
        assert_eq!(adaptive.estimate(), None);
        adaptive.set_enabled(false);
        assert!(!adaptive.enabled());
        // Clones (given to the media loop and capture threads) share the state.
        adaptive.clone().set_enabled(true);
        assert!(adaptive.enabled());
        adaptive.clone().set_estimate(900_000);
        assert_eq!(adaptive.estimate(), Some(900_000));
    }

    fn make_obu(typ: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![(typ << 3) | 0x02];
        video_codec::av1_write_leb128(&mut out, payload.len());
        out.extend_from_slice(payload);
        out
    }

    fn run_depacketizer(packets: &[(Vec<u8>, bool)]) -> (Vec<u8>, bool) {
        let mut dep = Av1Depacketizer::default();
        let mut out = Vec::new();
        let mut key = false;
        for (payload, marker) in packets {
            if let Some((data, k, _pts)) = dep.push(1000, *marker, payload) {
                out = data;
                key = k;
            }
        }
        (out, key)
    }

    #[test]
    fn av1_packetize_depacketize_roundtrip() {
        let seq = make_obu(1, &[1, 2, 3, 4]);
        let big_payload: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
        let big = make_obu(6, &big_payload);
        let frame2 = make_obu(6, &[7, 8, 9]);
        let mut au = Vec::new();
        au.extend_from_slice(&video_codec::AV1_TEMPORAL_DELIMITER);
        au.extend_from_slice(&seq);
        au.extend_from_slice(&big);
        au.extend_from_slice(&frame2);
        let packets = packetize_av1(&au, true);
        assert!(packets.len() >= 4, "store OBU skal deles i flere pakker");
        assert_eq!(packets[0].0[0] & 0x08, 0x08, "N skal være sat på keyframe");
        assert_eq!(packets[0].0[0] & 0x80, 0, "Z skal være 0 på første pakke");
        assert!(packets.last().unwrap().1, "marker på sidste pakke");
        assert!(packets[..packets.len() - 1].iter().all(|(_, m)| !*m));
        let (data, key) = run_depacketizer(&packets);
        assert!(key, "keyframe skal bevares");
        assert_eq!(data, au, "depaketeret AV1-stream skal matche originalen");
        let delta = packetize_av1(&frame2, false);
        assert_eq!(delta.len(), 1);
        assert_eq!(delta[0].0[0] & 0x08, 0, "N skal ikke være sat på delta-frame");
        let (data, key) = run_depacketizer(&delta);
        assert!(!key);
        let mut expected = Vec::new();
        expected.extend_from_slice(&video_codec::AV1_TEMPORAL_DELIMITER);
        expected.extend_from_slice(&frame2);
        assert_eq!(data, expected);
    }

    #[test]
    fn av1_depacketizes_w0_multi_element() {
        let seq = make_obu(1, &[1, 2, 3]);
        let frame = make_obu(6, &[4, 5]);
        let el1 = video_codec::av1_obu_to_rtp_element(&seq).unwrap();
        let el2 = video_codec::av1_obu_to_rtp_element(&frame).unwrap();
        let mut pkt = vec![0x08u8];
        video_codec::av1_write_leb128(&mut pkt, el1.len());
        pkt.extend_from_slice(&el1);
        video_codec::av1_write_leb128(&mut pkt, el2.len());
        pkt.extend_from_slice(&el2);
        let mut dep = Av1Depacketizer::default();
        let (data, key, _) = dep.push(500, true, &pkt).expect("AU");
        assert!(key);
        let mut expected = Vec::new();
        expected.extend_from_slice(&video_codec::AV1_TEMPORAL_DELIMITER);
        expected.extend_from_slice(&seq);
        expected.extend_from_slice(&frame);
        assert_eq!(data, expected);
    }

    #[test]
    fn audio_rtp_parameters_follow_stereo_and_bitrate() {
        let mono = audio_rtp_parameters(42, MID_AUDIO, false, 128);
        let p = &mono["codecs"][0]["parameters"];
        assert_eq!(p["stereo"], 0);
        assert_eq!(p["sprop-stereo"], 0);
        assert_eq!(p["usedtx"], 0);
        assert_eq!(p["maxaveragebitrate"], 128_000);

        let stereo = audio_rtp_parameters(43, MID_AUDIO, true, 320);
        let p = &stereo["codecs"][0]["parameters"];
        assert_eq!(p["stereo"], 1);
        assert_eq!(p["sprop-stereo"], 1);
        assert_eq!(p["maxaveragebitrate"], 320_000);

        // Unlisted bitrates fall back to the nearest offered choice.
        let odd = audio_rtp_parameters(44, MID_AUDIO, false, 999);
        assert_eq!(odd["codecs"][0]["parameters"]["maxaveragebitrate"], 320_000);
    }

    #[test]
    fn screen_degradation_auto_keeps_size_and_fps() {
        // Auto only lowers the bitrate, even when the budget is tiny.
        assert_eq!(
            screen_degradation_plan(
                ScreenDegradation::Auto,
                1920,
                1080,
                30,
                4_500_000,
                Some(300_000)
            ),
            (1920, 1080, 30)
        );
        // With no estimate yet the chosen quality is kept in every mode.
        for pref in [
            ScreenDegradation::Auto,
            ScreenDegradation::Balanced,
            ScreenDegradation::Framerate,
            ScreenDegradation::Resolution,
        ] {
            assert_eq!(
                screen_degradation_plan(pref, 1280, 720, 60, 4_500_000, None),
                (1280, 720, 60)
            );
            assert_eq!(
                screen_degradation_plan(pref, 1280, 720, 60, 4_500_000, Some(9_000_000)),
                (1280, 720, 60)
            );
        }
    }

    #[test]
    fn screen_degradation_modes_lower_the_right_dimension() {
        let base = 4_500_000;
        let low = Some(1_500_000); // One third of the chosen bitrate.
        // Framerate keeps the frame rate and lowers the resolution.
        let (w, h, fps) =
            screen_degradation_plan(ScreenDegradation::Framerate, 1920, 1080, 30, base, low);
        assert!(w < 1920 && h < 1080);
        assert_eq!((w % 2, h % 2), (0, 0));
        assert_eq!(fps, 30);
        // Resolution keeps the size and lowers the frame rate.
        assert_eq!(
            screen_degradation_plan(ScreenDegradation::Resolution, 1920, 1080, 30, base, low),
            (1920, 1080, 15)
        );
        // Balanced lowers both.
        let (w, h, fps) =
            screen_degradation_plan(ScreenDegradation::Balanced, 1920, 1080, 30, base, low);
        assert!(w < 1920 && h < 1080 && fps < 30);
        // A healthy budget keeps everything.
        assert_eq!(
            screen_degradation_plan(
                ScreenDegradation::Balanced,
                1920,
                1080,
                30,
                base,
                Some(4_000_000)
            ),
            (1920, 1080, 30)
        );
        // A very low budget never drops below the floor nor to zero.
        let (w, h, fps) = screen_degradation_plan(
            ScreenDegradation::Resolution,
            640,
            360,
            15,
            base,
            Some(100_000),
        );
        assert_eq!((w, h), (640, 360));
        assert_eq!(fps, 5);
        let (w, h, fps) = screen_degradation_plan(
            ScreenDegradation::Framerate,
            640,
            360,
            15,
            base,
            Some(100_000),
        );
        assert!(w >= 160 && h >= 90 && w < 640 && h < 360);
        assert_eq!(fps, 15);
    }

    #[test]
    fn screen_degradation_pref_parses() {
        assert_eq!(ScreenDegradation::from_pref("auto"), ScreenDegradation::Auto);
        assert_eq!(
            ScreenDegradation::from_pref("balanced"),
            ScreenDegradation::Balanced
        );
        assert_eq!(
            ScreenDegradation::from_pref("framerate"),
            ScreenDegradation::Framerate
        );
        assert_eq!(
            ScreenDegradation::from_pref("resolution"),
            ScreenDegradation::Resolution
        );
        assert_eq!(ScreenDegradation::from_pref("unknown"), ScreenDegradation::Auto);
        assert_eq!(ScreenDegradation::from_pref(""), ScreenDegradation::Auto);
    }
}
