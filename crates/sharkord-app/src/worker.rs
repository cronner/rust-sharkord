use std::sync::mpsc::Sender;

use serde_json::{json, Value};
use sharkord_core::model::JoinData;
use sharkord_core::state::{SessionEvent, VoiceUserState};
use sharkord_native::http;
use sharkord_native::session::Session;
use sharkord_native::NetError;
use tokio::sync::{mpsc, watch};

use crate::disk_cache;
use crate::voice_engine::{self, EngineCommand, EngineEvent, ScreenQuality, VoiceEngine};

#[allow(dead_code)]
pub enum UiCommand {
    Connect {
        base_url: String,
        identity: String,
        password: String,
        invite: String,
        server_password: Option<String>,
        saved_token: Option<String>,
    },
    SelectChannel {
        channel_id: i64,
    },
    SendMessage {
        channel_id: i64,
        content: String,
        reply_to: Option<i64>,
        parent_message_id: Option<i64>,
    },
    MarkRead {
        channel_id: i64,
    },
    JoinVoice {
        channel_id: i64,
        mic_muted: bool,
        sound_muted: bool,
    },
    LeaveVoice,
    /// Live update of the microphone noise filters while in voice.
    SetMicFilters(crate::audio_engine::MicFilterConfig),
    /// Live update of one remote user's playback volume.
    SetUserVolume { user_id: i64, volume: f32 },
    /// Send a floating emoji reaction to the current voice channel.
    SendVoiceReaction { emoji: String },
    UpdateVoiceState {
        channel_id: i64,
        mic_muted: bool,
        sound_muted: bool,
        webcam_enabled: bool,
        sharing_screen: bool,
    },
    ToggleScreenShare {
        /// `None` = all system audio, `Some(pid)` = only that app/game.
        audio_pid: Option<u32>,
        audio_enabled: bool,
        quality: ScreenQuality,
        target: crate::video_codec::CaptureTarget,
        codec: crate::video_codec::VideoCodec,
    },
    ToggleCamera {
        webcam_id: String,
        width: u32,
        height: u32,
        fps: u32,
    },
    Disconnect,
    /// Generic tRPC query whose result is routed back by `key` (settings panels).
    RpcQuery {
        key: String,
        path: String,
        input: Option<Value>,
    },
    /// Execute a plugin command and route the result back to the admin panel.
    PluginExecuteCommand {
        plugin_id: String,
        command_name: String,
        args: Value,
    },
    /// Run a plugin action (music-bot/IPtv topbar panels) via plugins.executeAction.
    PluginAction {
        plugin_id: String,
        action_name: String,
        payload: Value,
        generation: u64,
    },
    /// Generic tRPC mutation whose result is routed back by `key`.
    RpcMutate {
        key: String,
        path: String,
        input: Option<Value>,
        ok: String,
    },
    /// Upload an avatar/banner (`kind` = "avatar" | "banner"); `file_path = None` removes it.
    UploadProfileImage {
        kind: String,
        file_path: Option<String>,
    },
    /// Upload or remove (`None`) the server logo.
    UploadServerLogo {
        file_path: Option<String>,
    },
    /// Upload an image and add it as a custom emoji.
    AddEmoji {
        name: String,
        file_path: String,
    },
    // Admin / server settings
    GetServerSettings,
    UpdateServerSettings {
        settings: Value,
    },
    AddCategory {
        name: String,
    },
    UpdateCategory {
        id: i64,
        name: String,
    },
    DeleteCategory {
        id: i64,
    },
    AddChannel {
        name: String,
        kind: String,
        category_id: i64,
    },
    UpdateChannel {
        id: i64,
        name: String,
    },
    DeleteChannel {
        id: i64,
    },
    // Message actions
    EditMessage {
        message_id: i64,
        text: String,
    },
    DeleteMessage {
        message_id: i64,
    },
    TogglePin {
        message_id: i64,
    },
    ToggleReaction {
        message_id: i64,
        emoji: String,
    },
    OpenDm {
        user_id: i64,
    },
    GetPinned {
        channel_id: i64,
    },
    LoadAttachment {
        url: String,
        dest: String,
    },
    /// Fetch an absolute URL (image, server info, marketplace registry) and return the bytes.
    FetchUrl {
        key: String,
        url: String,
    },
    /// Upload a plugin archive from a local path via `POST /plugin-upload`.
    UploadPlugin {
        file_path: String,
    },
}

#[allow(dead_code)]
pub enum UiEvent {
    Connected {
        join: JoinData,
        base_url: String,
        token: String,
        logo: Option<Value>,
    },
    ConnectError {
        message: String,
        /// True when the saved login is no longer valid (HTTP 401/403).
        auth_failed: bool,
    },
    NeedsServerPassword {
        base_url: String,
        token: String,
    },
    Messages {
        channel_id: i64,
        messages: Vec<sharkord_core::model::Message>,
    },
    Session(SessionEvent),
    VoiceJoined {
        channel_id: i64,
    },
    VoiceLeft,
    VoiceJoinFailed(String),
    VoiceEngine(EngineEvent),
    ActionError(String),
    Disconnected(String),
    ServerSettings(Value),
    AdminDone(String),
    AdminError(String),
    RpcData {
        key: String,
        value: Value,
    },
    RpcDone {
        key: String,
        message: String,
    },
    RpcError {
        key: String,
        error: String,
    },
    PluginCommandResult {
        plugin_id: String,
        result: Result<Value, String>,
    },
    PluginActionResult {
        plugin_id: String,
        action_name: String,
        generation: u64,
        result: Result<Value, String>,
    },
    DmOpened {
        channel_id: i64,
        user_id: i64,
    },
    PinnedMessages {
        channel_id: i64,
        messages: Vec<sharkord_core::model::Message>,
    },
    AttachmentReady {
        url: String,
        path: String,
    },
    AttachmentFailed {
        url: String,
        error: String,
    },
    UrlData {
        key: String,
        bytes: Vec<u8>,
    },
    UrlError {
        key: String,
        error: String,
    },
}

/// Sends UI events to the app and wakes egui so the event is handled right
/// away instead of waiting for a repaint timer.
#[derive(Clone)]
pub struct UiSender {
    tx: Sender<UiEvent>,
    ctx: Option<eframe::egui::Context>,
}

impl UiSender {
    fn new(tx: Sender<UiEvent>, ctx: Option<eframe::egui::Context>) -> Self {
        UiSender { tx, ctx }
    }

    pub fn send(&self, ev: UiEvent) -> Result<(), std::sync::mpsc::SendError<UiEvent>> {
        let res = self.tx.send(ev);
        if let Some(ctx) = &self.ctx {
            crate::tray::wake_ui(ctx);
        }
        res
    }
}

pub fn spawn_worker(
    mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    ev_tx: Sender<UiEvent>,
    frames: crate::voice_engine::SharedFrames,
    ctx: eframe::egui::Context,
) {
    let ev_tx = UiSender::new(ev_tx, Some(ctx));
    std::thread::Builder::new()
        .name("sharkord-core".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ev_tx.send(UiEvent::ConnectError {
                        message: tr_fmt!("kunne ikke starte netværkstråd: {e}", "could not start the network thread: {e}"),
                        auth_failed: false,
                    });
                    return;
                }
            };
            rt.block_on(worker_main(&mut cmd_rx, &ev_tx, frames));
        })
        .expect("spawn network thread");
}

type ActiveSession = (
    Session,
    mpsc::UnboundedReceiver<SessionEvent>,
    watch::Receiver<Option<String>>,
);

async fn do_connect(
    ev: &UiSender,
    base_url: String,
    identity: String,
    password: String,
    invite: String,
    server_password: Option<String>,
    saved_token: Option<String>,
) -> Option<ActiveSession> {
    let base = sharkord_core::url::normalize_base_url(&base_url);

    let token = match saved_token {
        Some(t) if !t.is_empty() => {
            // A stored token is bound to the server it was issued for.
            let cfg = crate::config::load();
            if !cfg.token_base_url.is_empty()
                && sharkord_core::url::normalize_base_url(&cfg.token_base_url) != base
            {
                let _ = ev.send(UiEvent::ConnectError {
                    message: tr!(
                        "den gemte adgangsnøgle hører til en anden server – log ind igen.",
                        "The saved token belongs to another server – log in again."
                    )
                    .to_string(),
                    auth_failed: true,
                });
                return None;
            }
            t
        }
        _ => match http::login(&base, &identity, &password, Some(&invite)).await {
            Ok(t) => t,
            Err(e) => {
                let text = e.to_string();
                let _ = ev.send(UiEvent::ConnectError {
                    auth_failed: is_auth_error(&text),
                    message: text,
                });
                return None;
            }
        },
    };

    match Session::connect(&base, &token, server_password.as_deref(), "en").await {
        Ok((session, events, closed)) => {
            let join = session.join.clone();
            let logo = session.info.as_ref().and_then(|info| info.logo.clone());
            let _ = ev.send(UiEvent::Connected {
                join,
                base_url: base,
                token,
                logo,
            });
            Some((session, events, closed))
        }
        Err(NetError::Core(sharkord_core::CoreError::NeedsServerPassword { .. })) => {
            let _ = ev.send(UiEvent::NeedsServerPassword { base_url: base, token });
            None
        }
        Err(e) => {
            let text = e.to_string();
            let _ = ev.send(UiEvent::ConnectError {
                auth_failed: is_auth_error(&text),
                message: text,
            });
            None
        }
    }
}

/// True when an error means the saved login is no longer valid (so it should be
/// deleted). Network errors, timeouts and malformed server responses keep the
/// saved login for a retry.
pub(crate) fn is_auth_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("login failed")
        || lower.contains("invalid credentials")
        || lower.contains("invalid token")
        || lower.contains("token expired")
        || lower.contains("not authenticated")
    {
        return true;
    }
    // Only count status codes when the text really describes an HTTP status.
    // A bare number such as "channel 403 not found" must not log the user out.
    const STATUS_HINTS: [&str; 8] = [
        "http 401",
        "http 403",
        "status 401",
        "status 403",
        "401 unauthorized",
        "403 forbidden",
        "(401)",
        "(403)",
    ];
    STATUS_HINTS.iter().any(|hint| lower.contains(hint))
}

async fn next_session_event(
    rx: &mut Option<mpsc::UnboundedReceiver<SessionEvent>>,
) -> Option<SessionEvent> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

fn is_not_in_voice_error(e: &NetError) -> bool {
    let text = e.to_string().to_lowercase();
    text.contains("not in a voice channel") || text.contains("not in voice channel")
}

async fn next_engine_event(engine: &mut Option<VoiceEngine>) -> Option<EngineEvent> {
    match engine {
        Some(e) => e.ev_rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn wait_closed(closed: &mut Option<watch::Receiver<Option<String>>>) {
    match closed {
        Some(rx) => loop {
            if rx.borrow().is_some() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        },
        None => std::future::pending().await,
    }
}

async fn admin_mutate(
    ev: &UiSender,
    session: Option<&Session>,
    path: &str,
    input: Value,
    ok_message: &str,
) {
    let Some(session) = session else {
        let _ = ev.send(UiEvent::AdminError(tr!("ikke forbundet", "not connected").to_string()));
        return;
    };
    match session.trpc().mutate(path, Some(input)).await {
        Ok(_) => {
            let _ = ev.send(UiEvent::AdminDone(ok_message.to_string()));
        }
        Err(e) => {
            let _ = ev.send(UiEvent::AdminError(e.to_string()));
        }
    }
}

async fn worker_main(
    cmd_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    ev_tx: &UiSender,
    frames: crate::voice_engine::SharedFrames,
) {
    // Move cache files from the old `%TEMP%` folder into the app data cache,
    // then trim both caches so a large cache left by an earlier session is
    // brought back under the limit right away. Run on the blocking pool so a
    // one-time cross-drive copy cannot stall the async worker loop.
    let _ = tokio::task::spawn_blocking(|| {
        disk_cache::migrate_legacy_temp_cache();
        disk_cache::prune(&disk_cache::media_dir(), disk_cache::CACHE_LIMIT_BYTES, None);
        disk_cache::prune(&disk_cache::images_dir(), disk_cache::CACHE_LIMIT_BYTES, None);
    })
    .await;
    let mut session: Option<Session> = None;
    let mut events: Option<mpsc::UnboundedReceiver<SessionEvent>> = None;
    let mut closed: Option<watch::Receiver<Option<String>>> = None;
    let mut engine: Option<VoiceEngine> = None;
    let mut engine_reported_error = false;
    let mut joined_channel: Option<i64> = None;
    let mut sharing_screen = false;
    let mut webcam_enabled = false;
    let mut mic_muted = false;
    let mut sound_muted = false;
    let mut server_muted = false;
    // One task serializes voice.updateState mutations and drops stale snapshots,
    // so rapid toggles cannot reach the server out of order or block the loop.
    let (voice_state_tx, mut voice_state_rx) = mpsc::unbounded_channel::<(
        std::sync::Arc<sharkord_native::trpc::TrpcClient>,
        Value,
    )>();
    tokio::spawn(async move {
        while let Some((trpc, input)) = voice_state_rx.recv().await {
            let mut latest = (trpc, input);
            while let Ok(next) = voice_state_rx.try_recv() {
                latest = next;
            }
            let _ = latest.0.mutate("voice.updateState", Some(latest.1)).await;
        }
    });
    // When this client joins while the same user is already in voice on another
    // client, the server first broadcasts an own-user leave for the old session
    // and then the new join. Ignore that transient leave right after our join.
    let mut suppress_own_left_until: Option<tokio::time::Instant> = None;

    loop {
        let closed_reason = match closed.as_ref() {
            Some(c) => c.borrow().clone(),
            None => None,
        };
        if let Some(reason) = closed_reason {
            if let Some(eng) = engine.take() {
                eng.shutdown().await;
            }
            joined_channel = None;
            session = None;
            events = None;
            closed = None;
            let _ = ev_tx.send(UiEvent::Disconnected(reason));
        }

        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break; };
                match cmd {
                    UiCommand::Connect { base_url, identity, password, invite, server_password, saved_token } => {
                        session = None;
                        events = None;
                        closed = None;
                        if let Some((s, e, c)) = do_connect(
                            ev_tx, base_url, identity, password, invite, server_password, saved_token,
                        ).await {
                            session = Some(s);
                            events = Some(e);
                            closed = Some(c);
                        }
                    }
                    UiCommand::SelectChannel { channel_id } => {
                        if let Some(s) = session.as_ref() {
                            match s.get_messages(channel_id, 100).await {
                                Ok(messages) => {
                                    let _ = ev_tx.send(UiEvent::Messages { channel_id, messages });
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                                        "kunne ikke hente beskeder: {e}",
                                        "could not load messages: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    UiCommand::SendMessage { channel_id, content, reply_to, parent_message_id } => {
                        if content.trim().is_empty() {
                            continue;
                        }
                        if let Some(s) = session.as_ref() {
                            if let Err(e) = s
                                .send_message_full(channel_id, &content, reply_to, parent_message_id)
                                .await
                            {
                                let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                                    "kunne ikke sende besked: {e}",
                                    "could not send the message: {e}"
                                )));
                            }
                        }
                    }
                    UiCommand::MarkRead { channel_id } => {
                        if let Some(s) = session.as_ref() {
                            let _ = s.mark_as_read(channel_id).await;
                        }
                    }
                    UiCommand::JoinVoice {
                        channel_id,
                        mic_muted: want_mic,
                        sound_muted: want_sound,
                    } => {
                        let already_active = joined_channel == Some(channel_id)
                            && !engine_reported_error
                            && engine.as_ref().is_some_and(|e| !e.is_finished());
                        if already_active {
                            continue;
                        }
                        // Stop the previous media engine completely before
                        // asking the server to join again. The server keys its
                        // transports by user id, so an old engine still calling
                        // connectProducerTransport could otherwise connect the
                        // new engine's transport and cause "connect() already
                        // called".
                        if let Some(eng) = engine.take() {
                            eng.shutdown().await;
                        }
                        crate::voice_engine::clear_frames(&frames);
                        sharing_screen = false;
                        webcam_enabled = false;
                        if let Some(s) = session.as_ref() {
                            match s
                                .join_voice_with_state(channel_id, want_mic, want_sound)
                                .await
                            {
                                Ok(_) => {
                                    joined_channel = Some(channel_id);
                                    sharing_screen = false;
                                    webcam_enabled = false;
                                    mic_muted = want_mic;
                                    sound_muted = want_sound;
                                    server_muted = false;
                                    engine_reported_error = false;
                                    suppress_own_left_until = Some(
                                        tokio::time::Instant::now()
                                            + std::time::Duration::from_secs(3),
                                    );
                                    let prefs = crate::config::load().prefs;
                                    let mic_filters = crate::audio_engine::MicFilterConfig {
                                        noise_suppression: prefs.noise_suppression != "none",
                                        noise_gate_enabled: prefs.noise_gate_enabled,
                                        noise_gate_threshold_db: prefs.noise_gate_threshold_db as f32,
                                        auto_gain_control: prefs.auto_gain_control,
                                    };
                                    match voice_engine::spawn_with_state(
                                        s.trpc().clone(),
                                        s.join.own_user_id,
                                        channel_id,
                                        &s.base_url,
                                        Some(prefs.microphone_id).filter(|v| !v.is_empty()),
                                        Some(prefs.playback_id).filter(|v| !v.is_empty()),
                                        prefs.hardware_acceleration,
                                        mic_filters,
                                        mic_muted,
                                        sound_muted,
                                        &prefs.gpu_name,
                                        frames.clone(),
                                    ) {
                                        Ok(eng) => engine = Some(eng),
                                        Err(e) => {
                                            let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                                                "stemme forbundet uden medie-motor: {e}",
                                                "voice connected without a media engine: {e}"
                                            )));
                                        }
                                    }
                                    let _ = ev_tx.send(UiEvent::VoiceJoined { channel_id });
                                    let _ = ev_tx.send(UiEvent::Session(
                                        SessionEvent::VoiceUserStateUpdated {
                                            channel_id,
                                            user_id: s.join.own_user_id,
                                            state: VoiceUserState {
                                                mic_muted: mic_muted,
                                                sound_muted: sound_muted,
                                                webcam_enabled: false,
                                                sharing_screen: false,
                                                server_muted,
                                            },
                                        },
                                    ));
                                }
                                Err(e) => {
                                    joined_channel = None;
                                    let _ = ev_tx.send(UiEvent::VoiceJoinFailed(tr_fmt!(
                                        "kunne ikke deltage i stemmekanalen: {e}",
                                        "could not join the voice channel: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    UiCommand::UpdateVoiceState {
                        channel_id,
                        mic_muted: new_mic,
                        sound_muted: new_sound,
                        webcam_enabled: new_cam,
                        sharing_screen: new_screen,
                    } => {
                        let prev_mic = mic_muted;
                        let prev_sound = sound_muted;
                        let prev_cam = webcam_enabled;
                        let prev_screen = sharing_screen;
                        mic_muted = new_mic;
                        sound_muted = new_sound;
                        webcam_enabled = new_cam;
                        sharing_screen = new_screen;
                        if let Some(eng) = engine.as_ref() {
                            let _ = eng.cmd_tx.send(EngineCommand::SetMicMuted(new_mic));
                            let _ = eng.cmd_tx.send(EngineCommand::SetSoundMuted(new_sound));
                        }
                        if let Some(s) = session.as_ref() {
                            let own_state = |mic: bool, sound: bool, cam: bool, screen: bool| {
                                SessionEvent::VoiceUserStateUpdated {
                                    channel_id,
                                    user_id: s.join.own_user_id,
                                    state: VoiceUserState {
                                        mic_muted: mic,
                                        sound_muted: sound,
                                        webcam_enabled: cam,
                                        sharing_screen: screen,
                                        server_muted,
                                    },
                                }
                            };
                            // Apply the new state right away so repeated clicks
                            // (for example undeafen right after deafen) build on
                            // the new values instead of the stale server state.
                            let _ = ev_tx.send(UiEvent::Session(own_state(
                                new_mic, new_sound, new_cam, new_screen,
                            )));
                            match s
                                .trpc()
                                .mutate(
                                    "voice.updateState",
                                    Some(json!({
                                        "micMuted": new_mic,
                                        "soundMuted": new_sound,
                                        "webcamEnabled": new_cam,
                                        "sharingScreen": new_screen,
                                    })),
                                )
                                .await
                            {
                                Ok(_) => {}
                                Err(e) => {
                                    mic_muted = prev_mic;
                                    sound_muted = prev_sound;
                                    webcam_enabled = prev_cam;
                                    sharing_screen = prev_screen;
                                    if let Some(eng) = engine.as_ref() {
                                        let _ = eng
                                            .cmd_tx
                                            .send(EngineCommand::SetMicMuted(prev_mic));
                                        let _ = eng
                                            .cmd_tx
                                            .send(EngineCommand::SetSoundMuted(prev_sound));
                                    }
                                    let _ = ev_tx.send(UiEvent::Session(own_state(
                                        prev_mic, prev_sound, prev_cam, prev_screen,
                                    )));
                                    let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                                        "kunne ikke ændre stemmetilstand: {e}",
                                        "could not change the voice state: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    UiCommand::ToggleScreenShare { audio_pid, audio_enabled, quality, target, codec } => match engine.as_ref() {
                        Some(eng) => {
                            let _ = if sharing_screen {
                                eng.cmd_tx.send(EngineCommand::StopScreenShare)
                            } else {
                                eng.cmd_tx.send(EngineCommand::StartScreenShare {
                                    audio_pid,
                                    audio_enabled,
                                    quality,
                                    target,
                                    codec,
                                })
                            };
                        }
                        None => {
                            let _ = ev_tx.send(UiEvent::ActionError(
                                tr!("du er ikke forbundet til stemme", "you are not connected to voice").to_string(),
                            ));
                        }
                    },
                    UiCommand::ToggleCamera { webcam_id, width, height, fps } => match engine.as_ref() {
                        Some(eng) => {
                            let _ = if webcam_enabled {
                                eng.cmd_tx.send(EngineCommand::StopCamera)
                            } else {
                                let cameras = crate::video_codec::list_cameras();
                                let device_index = cameras
                                    .iter()
                                    .position(|c| c == &webcam_id)
                                    .unwrap_or(0);
                                eng.cmd_tx.send(EngineCommand::StartCamera {
                                    device_index,
                                    width,
                                    height,
                                    fps,
                                })
                            };
                        }
                        None => {
                            let _ = ev_tx.send(UiEvent::ActionError(
                                tr!("du er ikke forbundet til stemme", "you are not connected to voice").to_string(),
                            ));
                        }
                    },
                    UiCommand::LeaveVoice => {
                        if let Some(eng) = engine.take() {
                            eng.shutdown().await;
                        }
                        crate::voice_engine::clear_frames(&frames);
                        joined_channel = None;
                        sharing_screen = false;
                        webcam_enabled = false;
                        mic_muted = false;
                        sound_muted = false;
                        if let Some(s) = session.as_ref() {
                            match s.leave_voice().await {
                                Ok(_) => {
                                    let _ = ev_tx.send(UiEvent::VoiceLeft);
                                }
                                Err(e) if is_not_in_voice_error(&e) => {
                                    // The user already left on another client (for example the
                                    // web version), or the server dropped them from voice.
                                    // Treat the local leave as completed instead of showing
                                    // an error and keeping the UI stuck in voice.
                                    let _ = ev_tx.send(UiEvent::VoiceLeft);
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                                        "kunne ikke forlade stemmekanalen: {e}",
                                        "could not leave the voice channel: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    UiCommand::SetMicFilters(filters) => {
                        if let Some(eng) = engine.as_ref() {
                            let _ = eng.cmd_tx.send(EngineCommand::SetMicFilters(filters));
                        }
                    }
                    UiCommand::SetUserVolume { user_id, volume } => {
                        if let Some(eng) = engine.as_ref() {
                            let _ = eng
                                .cmd_tx
                                .send(EngineCommand::SetUserVolume { user_id, volume });
                        }
                    }
                    UiCommand::SendVoiceReaction { emoji } => {
                        if let Some(s) = session.as_ref() {
                            if let Err(e) = s
                                .trpc()
                                .mutate("voice.sendReaction", Some(json!({ "emoji": emoji })))
                                .await
                            {
                                let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                                    "kunne ikke sende stemmereaktionen: {e}",
                                    "could not send the voice reaction: {e}"
                                )));
                            }
                        }
                    }
                    UiCommand::Disconnect => {
                        if let Some(eng) = engine.take() {
                            eng.shutdown().await;
                        }
                        crate::voice_engine::clear_frames(&frames);
                        joined_channel = None;
                        sharing_screen = false;
                        webcam_enabled = false;
                        session = None;
                        events = None;
                        closed = None;
                        let _ = ev_tx.send(UiEvent::Disconnected(tr!("afbrudt", "disconnected").to_string()));
                    }
                    UiCommand::FetchUrl { key, url } => {
                        let ev = ev_tx.clone();
                        // Image keys cover avatars, banners, server logos and emojis.
                        let image = key.starts_with(crate::images::IMAGE_KEY_PREFIX);
                        tokio::spawn(async move {
                            if image {
                                if let Some(bytes) = disk_cache::load_cached_image(&url) {
                                    let _ = ev.send(UiEvent::UrlData { key, bytes });
                                    return;
                                }
                            }
                            match http::fetch_bytes(&url).await {
                                Ok(bytes) => {
                                    if image {
                                        disk_cache::store_image(&url, &bytes);
                                    }
                                    let _ = ev.send(UiEvent::UrlData { key, bytes });
                                }
                                Err(e) => {
                                    let _ = ev.send(UiEvent::UrlError {
                                        key,
                                        error: e.to_string(),
                                    });
                                }
                            }
                        });
                    }
                    UiCommand::UploadPlugin { file_path } => {
                        let key = "admin.plugins.upload".to_string();
                        let Some(s) = session.as_ref() else {
                            let _ = ev_tx.send(UiEvent::RpcError {
                                key,
                                error: tr!("ikke forbundet", "not connected").to_string(),
                            });
                            continue;
                        };
                        match http::upload_plugin(
                            &s.base_url,
                            &s.token,
                            std::path::Path::new(&file_path),
                        )
                        .await
                        {
                            Ok(v) => {
                                let name = v.get("name").and_then(Value::as_str).unwrap_or("plugin");
                                let version = v.get("version").and_then(Value::as_str).unwrap_or("");
                                let _ = ev_tx.send(UiEvent::RpcDone {
                                    key,
                                    message: tr_fmt!(
                                        "Udvidelsen {name} {version} er uploadet.",
                                        "The extension {name} {version} was uploaded."
                                    ),
                                });
                            }
                            Err(e) => {
                                let _ = ev_tx.send(UiEvent::RpcError {
                                    key,
                                    error: e.to_string(),
                                });
                            }
                        }
                    }
                    UiCommand::RpcQuery { key, path, input } => {
                        if let Some(s) = session.as_ref() {
                            match s.trpc().query(&path, input).await {
                                Ok(value) => {
                                    let _ = ev_tx.send(UiEvent::RpcData { key, value });
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::RpcError {
                                        key,
                                        error: e.to_string(),
                                    });
                                }
                            }
                        } else {
                            let _ = ev_tx.send(UiEvent::RpcError {
                                key,
                                error: tr!("ikke forbundet", "not connected").to_string(),
                            });
                        }
                    }
                    UiCommand::PluginExecuteCommand {
                        plugin_id,
                        command_name,
                        args,
                    } => {
                        if let Some(s) = session.as_ref() {
                            let input = json!({
                                "pluginId": plugin_id,
                                "commandName": command_name,
                                "args": args
                            });
                            let result = match s.trpc().mutate("plugins.executeCommand", Some(input)).await {
                                Ok(v) => Ok(v),
                                Err(e) => Err(e.to_string()),
                            };
                            let _ = ev_tx.send(UiEvent::PluginCommandResult { plugin_id, result });
                        } else {
                            let _ = ev_tx.send(UiEvent::PluginCommandResult {
                                plugin_id,
                                result: Err(tr!("ikke forbundet", "not connected").to_string()),
                            });
                        }
                    }
                    UiCommand::PluginAction {
                        plugin_id,
                        action_name,
                        payload,
                        generation,
                    } => {
                        if let Some(s) = session.as_ref() {
                            // Run off the worker loop: playlist reloads and music
                            // searches can be slow and must not stall voice or chat.
                            let trpc = s.trpc().clone();
                            let ev_tx = ev_tx.clone();
                            tokio::spawn(async move {
                                let mut obj = serde_json::Map::new();
                                obj.insert("pluginId".to_string(), json!(plugin_id));
                                obj.insert("actionName".to_string(), json!(action_name));
                                if !payload.is_null() {
                                    obj.insert("payload".to_string(), payload);
                                }
                                let result = match trpc
                                    .mutate("plugins.executeAction", Some(Value::Object(obj)))
                                    .await
                                {
                                    Ok(v) => Ok(v),
                                    Err(e) => Err(e.to_string()),
                                };
                                let _ = ev_tx.send(UiEvent::PluginActionResult {
                                    plugin_id,
                                    action_name,
                                    generation,
                                    result,
                                });
                            });
                        } else {
                            let _ = ev_tx.send(UiEvent::PluginActionResult {
                                plugin_id,
                                action_name,
                                generation,
                                result: Err(tr!("ikke forbundet", "not connected").to_string()),
                            });
                        }
                    }
                    UiCommand::RpcMutate { key, path, input, ok } => {
                        if let Some(s) = session.as_ref() {
                            match s.trpc().mutate(&path, input).await {
                                Ok(_) => {
                                    let _ = ev_tx.send(UiEvent::RpcDone { key, message: ok });
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::RpcError {
                                        key,
                                        error: e.to_string(),
                                    });
                                }
                            }
                        } else {
                            let _ = ev_tx.send(UiEvent::RpcError {
                                key,
                                error: tr!("ikke forbundet", "not connected").to_string(),
                            });
                        }
                    }
                    UiCommand::UploadProfileImage { kind, file_path } => {
                        let key = "user.profile_image".to_string();
                        let Some(s) = session.as_ref() else {
                            let _ = ev_tx.send(UiEvent::RpcError { key, error: tr!("ikke forbundet", "not connected").to_string() });
                            continue;
                        };
                        let mut input = json!({});
                        if let Some(path) = file_path {
                            match http::upload_file(&s.base_url, &s.token, std::path::Path::new(&path), "profile-image").await {
                                Ok(temp) => {
                                    let id = temp.get("id").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())));
                                    match id {
                                        Some(id) => input = json!({ "fileId": id }),
                                        None => {
                                            let _ = ev_tx.send(UiEvent::RpcError { key, error: tr!("upload gav intet fil-id", "the upload returned no file id").to_string() });
                                            continue;
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::RpcError { key, error: e.to_string() });
                                    continue;
                                }
                            }
                        }
                        let path = if kind == "banner" { "users.changeBanner" } else { "users.changeAvatar" };
                        match s.trpc().mutate(path, Some(input)).await {
                            Ok(_) => {
                                let _ = ev_tx.send(UiEvent::RpcDone { key, message: if kind == "banner" { tr!("Banneret er opdateret.", "The banner was updated.").to_string() } else { tr!("Avataren er opdateret.", "The avatar was updated.").to_string() } });
                            }
                            Err(e) => {
                                let _ = ev_tx.send(UiEvent::RpcError { key, error: e.to_string() });
                            }
                        }
                    }
                    UiCommand::UploadServerLogo { file_path } => {
                        let key = "admin.logo".to_string();
                        let Some(s) = session.as_ref() else {
                            let _ = ev_tx.send(UiEvent::RpcError { key, error: tr!("ikke forbundet", "not connected").to_string() });
                            continue;
                        };
                        let mut input = json!({});
                        if let Some(path) = file_path {
                            match http::upload_file(&s.base_url, &s.token, std::path::Path::new(&path), "profile-image").await {
                                Ok(temp) => {
                                    let id = temp.get("id").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())));
                                    match id {
                                        Some(id) => input = json!({ "fileId": id }),
                                        None => {
                                            let _ = ev_tx.send(UiEvent::RpcError { key, error: tr!("upload gav intet fil-id", "the upload returned no file id").to_string() });
                                            continue;
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::RpcError { key, error: e.to_string() });
                                    continue;
                                }
                            }
                        }
                        match s.trpc().mutate("others.changeLogo", Some(input)).await {
                            Ok(_) => {
                                let _ = ev_tx.send(UiEvent::RpcDone { key, message: tr!("Serverlogoet er opdateret.", "The server logo was updated.").to_string() });
                            }
                            Err(e) => {
                                let _ = ev_tx.send(UiEvent::RpcError { key, error: e.to_string() });
                            }
                        }
                    }
                    UiCommand::AddEmoji { name, file_path } => {
                        let key = "admin.emojis.add".to_string();
                        let Some(s) = session.as_ref() else {
                            let _ = ev_tx.send(UiEvent::RpcError { key, error: tr!("ikke forbundet", "not connected").to_string() });
                            continue;
                        };
                        match http::upload_file(&s.base_url, &s.token, std::path::Path::new(&file_path), "message").await {
                            Ok(temp) => {
                                let id = temp.get("id").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())));
                                match id {
                                    Some(id) => {
                                        match s.trpc().mutate("emojis.add", Some(json!([{ "fileId": id, "name": name }]))).await {
                                            Ok(_) => {
                                                let _ = ev_tx.send(UiEvent::RpcDone { key, message: tr!("Emojien er tilføjet.", "The emoji was added.").to_string() });
                                            }
                                            Err(e) => {
                                                let _ = ev_tx.send(UiEvent::RpcError { key, error: e.to_string() });
                                            }
                                        }
                                    }
                                    None => {
                                        let _ = ev_tx.send(UiEvent::RpcError { key, error: tr!("upload gav intet fil-id", "the upload returned no file id").to_string() });
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = ev_tx.send(UiEvent::RpcError { key, error: e.to_string() });
                            }
                        }
                    }
                    UiCommand::GetServerSettings => {
                        if let Some(s) = session.as_ref() {
                            match s.trpc().query("others.getSettings", None).await {
                                Ok(v) => {
                                    let _ = ev_tx.send(UiEvent::ServerSettings(v));
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::AdminError(tr_fmt!(
                                        "kunne ikke hente serverindstillinger: {e}",
                                        "could not load the server settings: {e}"
                                    )));
                                }
                            }
                        }
                    }
                    UiCommand::UpdateServerSettings { settings } => {
                        admin_mutate(ev_tx, session.as_ref(), "others.updateSettings", settings, tr!("Indstillingerne er gemt.", "Settings saved.")).await;
                    }
                    UiCommand::AddCategory { name } => {
                        admin_mutate(ev_tx, session.as_ref(), "categories.add", json!({ "name": name }), tr!("Kategorien er oprettet.", "The category was created.")).await;
                    }
                    UiCommand::UpdateCategory { id, name } => {
                        admin_mutate(ev_tx, session.as_ref(), "categories.update", json!({ "categoryId": id, "name": name }), tr!("Kategorien er opdateret.", "The category was updated.")).await;
                    }
                    UiCommand::DeleteCategory { id } => {
                        admin_mutate(ev_tx, session.as_ref(), "categories.delete", json!({ "categoryId": id }), tr!("Kategorien er slettet.", "The category was deleted.")).await;
                    }
                    UiCommand::AddChannel { name, kind, category_id } => {
                        admin_mutate(ev_tx, session.as_ref(), "channels.add", json!({ "name": name, "type": kind, "categoryId": category_id }), tr!("Kanalen er oprettet.", "The channel was created.")).await;
                    }
                    UiCommand::UpdateChannel { id, name } => {
                        admin_mutate(ev_tx, session.as_ref(), "channels.update", json!({ "channelId": id, "name": name }), tr!("Kanalen er opdateret.", "The channel was updated.")).await;
                    }
                    UiCommand::DeleteChannel { id } => {
                        admin_mutate(ev_tx, session.as_ref(), "channels.delete", json!({ "channelId": id }), tr!("Kanalen er slettet.", "The channel was deleted.")).await;
                    }
                    UiCommand::EditMessage { message_id, text } => {
                        if let Some(s) = session.as_ref() {
                            let input = sharkord_core::protocol::edit_message_input(message_id, &text);
                            if let Err(e) = s.trpc().mutate("messages.edit", Some(input)).await {
                                let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke redigere beskeden: {e}", "could not edit the message: {e}")));
                            }
                        }
                    }
                    UiCommand::DeleteMessage { message_id } => {
                        if let Some(s) = session.as_ref() {
                            if let Err(e) = s.trpc().mutate("messages.delete", Some(json!({ "messageId": message_id }))).await {
                                let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke slette beskeden: {e}", "could not delete the message: {e}")));
                            }
                        }
                    }
                    UiCommand::TogglePin { message_id } => {
                        if let Some(s) = session.as_ref() {
                            if let Err(e) = s.trpc().mutate("messages.togglePin", Some(json!({ "messageId": message_id }))).await {
                                let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke ændre pin: {e}", "could not change the pin: {e}")));
                            }
                        }
                    }
                    UiCommand::ToggleReaction { message_id, emoji } => {
                        if let Some(s) = session.as_ref() {
                            if let Err(e) = s.trpc().mutate("messages.toggleReaction", Some(json!({ "messageId": message_id, "emoji": emoji }))).await {
                                let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke reagere: {e}", "could not add the reaction: {e}")));
                            }
                        }
                    }
                    UiCommand::OpenDm { user_id } => {
                        if let Some(s) = session.as_ref() {
                            match s.trpc().mutate("dms.open", Some(json!({ "userId": user_id }))).await {
                                Ok(v) => {
                                    if let Some(channel_id) = v.get("channelId").and_then(Value::as_i64) {
                                        let _ = ev_tx.send(UiEvent::DmOpened { channel_id, user_id });
                                    }
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke åbne direkte besked: {e}", "could not open the direct message: {e}")));
                                }
                            }
                        }
                    }
                    UiCommand::GetPinned { channel_id } => {
                        if let Some(s) = session.as_ref() {
                            match s.trpc().query("messages.getPinned", Some(json!({ "channelId": channel_id }))).await {
                                Ok(v) => match serde_json::from_value::<Vec<sharkord_core::model::Message>>(v) {
                                    Ok(messages) => {
                                        let _ = ev_tx.send(UiEvent::PinnedMessages { channel_id, messages });
                                    }
                                    Err(e) => {
                                        let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke læse pinnede beskeder: {e}", "could not read the pinned messages: {e}")));
                                    }
                                },
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke hente pinnede beskeder: {e}", "could not load the pinned messages: {e}")));
                                }
                            }
                        }
                    }
                    UiCommand::LoadAttachment { url, dest } => {
                        let ev_tx = ev_tx.clone();
                        tokio::spawn(async move {
                            match http::download_to(&url, std::path::Path::new(&dest)).await {
                                Ok(()) => {
                                    disk_cache::prune(
                                        &disk_cache::media_dir(),
                                        disk_cache::CACHE_LIMIT_BYTES,
                                        Some(std::path::Path::new(&dest)),
                                    );
                                    let _ = ev_tx.send(UiEvent::AttachmentReady { url, path: dest });
                                }
                                Err(e) => {
                                    let _ = ev_tx.send(UiEvent::AttachmentFailed {
                                        url,
                                        error: e.to_string(),
                                    });
                                }
                            }
                        });
                    }
                }
            }
            ev = next_session_event(&mut events) => {
                if let Some(ev) = ev {
                    let own_left_active = match &ev {
                        SessionEvent::VoiceUserLeft {
                            channel_id,
                            user_id,
                        } => {
                            let own = joined_channel == Some(*channel_id)
                                && session
                                    .as_ref()
                                    .is_some_and(|s| s.join.own_user_id == *user_id);
                            if own
                                && suppress_own_left_until
                                    .is_some_and(|until| tokio::time::Instant::now() < until)
                            {
                                false
                            } else {
                                own
                            }
                        }
                        _ => false,
                    };
                    if own_left_active {
                        if let Some(eng) = engine.take() {
                            eng.shutdown().await;
                        }
                        crate::voice_engine::clear_frames(&frames);
                        joined_channel = None;
                        sharing_screen = false;
                        webcam_enabled = false;
                        mic_muted = false;
                        sound_muted = false;
                        server_muted = false;
                        let _ = ev_tx.send(UiEvent::VoiceLeft);
                    }
                    if let SessionEvent::VoiceUserJoined {
                        channel_id,
                        user_id,
                        state: voice_state,
                    }
                    | SessionEvent::VoiceUserStateUpdated {
                        channel_id,
                        user_id,
                        state: voice_state,
                    } = &ev
                    {
                        if joined_channel == Some(*channel_id)
                            && session
                                .as_ref()
                                .is_some_and(|s| s.join.own_user_id == *user_id)
                        {
                            // Keep the synthetic UI state below in step with a
                            // moderator mute until the server's own update lands.
                            server_muted = voice_state.server_muted;
                        }
                    }
                    let _ = ev_tx.send(UiEvent::Session(ev));
                }
            }
            ev = next_engine_event(&mut engine) => {
                if ev.is_none() {
                    // The engine task ended. Drop it so the select loop does not
                    // spin on the closed channel, and tell the UI if the engine did
                    // not already report why it stopped.
                    engine = None;
                    crate::voice_engine::clear_frames(&frames);
                    sharing_screen = false;
                    webcam_enabled = false;
                    let _ = ev_tx.send(UiEvent::VoiceEngine(EngineEvent::State {
                        sharing_screen: false,
                        webcam: false,
                    }));
                    if !engine_reported_error {
                        let _ = ev_tx.send(UiEvent::ActionError(
                            tr!("stemme-forbindelsen blev afbrudt", "the voice connection was interrupted").to_string(),
                        ));
                    }
                }
                if let Some(ev) = ev {
                    if matches!(ev, EngineEvent::Error(_)) {
                        engine_reported_error = true;
                    }
                    if let EngineEvent::VideoClosed { key } = &ev {
                        crate::voice_engine::remove_frame(&frames, key);
                    }
                    if let EngineEvent::State {
                        sharing_screen: new_screen,
                        webcam: new_cam,
                    } = &ev
                    {
                        sharing_screen = *new_screen;
                        webcam_enabled = *new_cam;
                        if let Some(s) = session.as_ref() {
                            // Hand the complete snapshot to the serializer task so
                            // engine events keep flowing while the RPC is in flight.
                            let _ = voice_state_tx.send((
                                s.trpc().clone(),
                                json!({
                                    "micMuted": mic_muted,
                                    "soundMuted": sound_muted,
                                    "webcamEnabled": webcam_enabled,
                                    "sharingScreen": sharing_screen,
                                }),
                            ));
                        }
                    }
                    let _ = ev_tx.send(UiEvent::VoiceEngine(ev));
                }
            }
            _ = wait_closed(&mut closed) => {
                // handled at the top of the loop
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_auth_error;

    #[test]
    fn auth_error_classification() {
        assert!(is_auth_error("HTTP 401 Unauthorized"));
        assert!(is_auth_error("login failed: forkert kode"));
        assert!(is_auth_error("UNAUTHORIZED"));
        assert!(!is_auth_error("ugyldigt svar fra serveren: expected value"));
        assert!(!is_auth_error(
            "tcp connect error: Connection refused (os error 10061)"
        ));
        assert!(!is_auth_error("HTTP 500 Internal Server Error"));
        assert!(!is_auth_error("timeout after 10s"));
        assert!(!is_auth_error("kunne ikke forbinde til port 4010"));
        // A number in another context must not delete the saved login.
        assert!(!is_auth_error("channel 403 not found"));
        assert!(!is_auth_error("message 401 is pinned"));
        assert!(!is_auth_error("filen er 1401 bytes"));
        assert!(is_auth_error("HTTP 403 Forbidden"));
        assert!(is_auth_error("status 401 fra serveren"));
        assert!(is_auth_error("UNAUTHORIZED: login required"));
        assert!(is_auth_error("FORBIDDEN"));
    }
}
