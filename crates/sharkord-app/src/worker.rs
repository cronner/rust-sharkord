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
    /// Connect with a token obtained just before (login, password reset or the
    /// server-password step), skipping the saved-token server check.
    ConnectWithToken {
        base_url: String,
        token: String,
        server_password: Option<String>,
        recovery_code: Option<String>,
    },
    /// Reset a forgotten password with a recovery or reset code, then sign in.
    ResetPassword {
        base_url: String,
        identity: String,
        code: String,
        password: String,
    },
    SelectChannel {
        channel_id: i64,
    },
    SendMessage {
        channel_id: i64,
        content: String,
        reply_to: Option<i64>,
        parent_message_id: Option<i64>,
        /// Local file paths to upload and attach to the message.
        files: Vec<String>,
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
    /// Internal: retry a voice join after the media connection dropped.
    RejoinVoice {
        channel_id: i64,
        mic_muted: bool,
        sound_muted: bool,
    },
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
    /// Generic tRPC mutation whose returned data is routed back by `key`
    /// (for actions that return a value, such as new recovery codes).
    RpcMutateForData {
        key: String,
        path: String,
        input: Option<Value>,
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
    /// Turn adaptive video bitrate on or off in an active call.
    SetAdaptiveBitrate(bool),
    /// Check GitHub for a newer release. Automatic checks stay quiet unless
    /// a newer version exists.
    CheckUpdate {
        automatic: bool,
    },
}

#[allow(dead_code)]
pub enum UiEvent {
    Connected {
        join: JoinData,
        base_url: String,
        token: String,
        logo: Option<Value>,
        /// Recovery code issued to a new account or after a password reset.
        recovery_code: Option<String>,
    },
    ConnectError {
        message: String,
        /// True when the saved login is no longer valid (HTTP 401/403).
        auth_failed: bool,
    },
    NeedsServerPassword {
        base_url: String,
        token: String,
        /// Recovery code waiting to be shown after the server password step.
        recovery_code: Option<String>,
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
    /// A message (with or without files) was stored by the server.
    MessageSent {
        channel_id: i64,
        parent_message_id: Option<i64>,
    },
    /// Sending failed; the composer keeps the text and files for a retry.
    MessageSendFailed {
        channel_id: i64,
        parent_message_id: Option<i64>,
    },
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
    UpdateCheck {
        automatic: bool,
        result: UpdateCheck,
    },
}

/// Result of checking GitHub for a newer release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate {
        current: String,
        latest: Option<String>,
    },
    Available {
        current: String,
        latest: String,
        url: String,
    },
    Error(String),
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
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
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
            rt.block_on(worker_main(&mut cmd_rx, &cmd_tx, &ev_tx, frames));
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
    let mut recovery_code: Option<String> = None;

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
        _ => match http::login_full(&base, &identity, &password, Some(&invite)).await {
            Ok(ok) => {
                recovery_code = ok.recovery_code;
                ok.token
            }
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

    connect_with_token(ev, base, token, server_password, recovery_code).await
}

/// Open a session with an already obtained token. A recovery code issued by the
/// login or reset response is passed on to the UI so it can be shown once.
async fn connect_with_token(
    ev: &UiSender,
    base: String,
    token: String,
    server_password: Option<String>,
    recovery_code: Option<String>,
) -> Option<ActiveSession> {
    match Session::connect(&base, &token, server_password.as_deref(), "en").await {
        Ok((session, events, closed)) => {
            let join = session.join.clone();
            let logo = session.info.as_ref().and_then(|info| info.logo.clone());
            let _ = ev.send(UiEvent::Connected {
                join,
                base_url: base,
                token,
                logo,
                recovery_code,
            });
            Some((session, events, closed))
        }
        Err(NetError::Core(sharkord_core::CoreError::NeedsServerPassword { .. })) => {
            let _ = ev.send(UiEvent::NeedsServerPassword {
                base_url: base,
                token,
                recovery_code,
            });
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

/// Remove temporary uploads that never became part of a message.
async fn delete_temporary_uploads(
    trpc: &std::sync::Arc<sharkord_native::trpc::TrpcClient>,
    file_ids: &[String],
) {
    for id in file_ids {
        let _ = trpc
            .mutate("files.deleteTemporary", Some(json!({ "fileId": id })))
            .await;
    }
}

/// Upload the attachments and send one chat message. If an upload or the send
/// fails, the temporary uploads are removed again and nothing is posted.
async fn send_message_task(
    trpc: std::sync::Arc<sharkord_native::trpc::TrpcClient>,
    base_url: String,
    token: String,
    ev_tx: UiSender,
    channel_id: i64,
    content: String,
    reply_to: Option<i64>,
    parent_message_id: Option<i64>,
    files: Vec<String>,
) {
    let mut file_ids: Vec<String> = Vec::with_capacity(files.len());
    let mut upload_error: Option<String> = None;
    for file_path in &files {
        match http::upload_file(&base_url, &token, std::path::Path::new(file_path), "message")
            .await
        {
            Ok(temp) => match http::uploaded_file_id(&temp) {
                Some(id) => file_ids.push(id),
                None => {
                    upload_error = Some(
                        tr!("upload gav intet fil-id", "the upload returned no file id")
                            .to_string(),
                    );
                    break;
                }
            },
            Err(e) => {
                upload_error = Some(tr_fmt!(
                    "kunne ikke uploade filen: {e}",
                    "could not upload the file: {e}"
                ));
                break;
            }
        }
    }
    if let Some(error) = upload_error {
        delete_temporary_uploads(&trpc, &file_ids).await;
        let _ = ev_tx.send(UiEvent::ActionError(error));
        let _ = ev_tx.send(UiEvent::MessageSendFailed {
            channel_id,
            parent_message_id,
        });
        return;
    }
    let input = sharkord_core::protocol::send_message_input_with_files(
        channel_id,
        &content,
        reply_to,
        parent_message_id,
        &file_ids,
    );
    match trpc.mutate("messages.send", Some(input)).await {
        Ok(_) => {
            let _ = ev_tx.send(UiEvent::MessageSent {
                channel_id,
                parent_message_id,
            });
        }
        Err(e) => {
            delete_temporary_uploads(&trpc, &file_ids).await;
            let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!(
                "kunne ikke sende besked: {e}",
                "could not send the message: {e}"
            )));
            let _ = ev_tx.send(UiEvent::MessageSendFailed {
                channel_id,
                parent_message_id,
            });
        }
    }
}

/// Run a mutation in its own task and show failures as an action error, so a
/// slow server cannot stall the worker loop.
fn spawn_action_mutate(
    trpc: std::sync::Arc<sharkord_native::trpc::TrpcClient>,
    path: &'static str,
    input: Option<Value>,
    ev: UiSender,
    da: &'static str,
    en: &'static str,
) {
    tokio::spawn(async move {
        if let Err(e) = trpc.mutate(path, input).await {
            let text = if crate::lang::is_en() {
                format!("{en}: {e}")
            } else {
                format!("{da}: {e}")
            };
            let _ = ev.send(UiEvent::ActionError(text));
        }
    });
}

/// Retry budget for the automatic voice rejoin after the media connection
/// dropped (network change, sleep).
const VOICE_REJOIN_MAX: u32 = 3;

/// Bookkeeping for the automatic voice rejoin. `target` stays set while a
/// retry is on its way, so a rejoin is still accepted after a failed attempt
/// cleared `joined_channel`. Leaving, switching channel, a manual join or a
/// successful rejoin clears the target and ignores stale retries.
#[derive(Default)]
struct VoiceRejoin {
    /// Channel a rejoin is scheduled for; `None` when none is pending.
    target: Option<i64>,
    attempts: u32,
}

impl VoiceRejoin {
    /// True while a scheduled rejoin for `channel_id` is still wanted.
    fn accepts(&self, channel_id: i64) -> bool {
        self.target == Some(channel_id)
    }

    /// The media connection to `channel_id` was lost. Returns the delay before
    /// the first attempt, or `None` when no attempts are left.
    fn lost(&mut self, channel_id: i64) -> Option<std::time::Duration> {
        self.target = Some(channel_id);
        if self.attempts >= VOICE_REJOIN_MAX {
            return None;
        }
        self.attempts = 1;
        Some(std::time::Duration::from_secs(1))
    }

    /// A rejoin attempt failed. Returns the delay before the next attempt, or
    /// `None` when the attempts are used up.
    fn retry(&mut self) -> Option<std::time::Duration> {
        if self.attempts >= VOICE_REJOIN_MAX {
            return None;
        }
        self.attempts += 1;
        Some(std::time::Duration::from_secs(1 + self.attempts as u64))
    }

    /// No rejoin is pending any more (joined, left, disconnected or gave up).
    fn reset(&mut self) {
        self.target = None;
        self.attempts = 0;
    }
}

/// Queue an automatic voice rejoin after `delay`. The worker ignores it when
/// the user has left or switched channel in the meantime.
fn schedule_voice_rejoin(
    cmd_tx: &mpsc::UnboundedSender<UiCommand>,
    channel_id: i64,
    mic_muted: bool,
    sound_muted: bool,
    delay: std::time::Duration,
) {
    let cmd_tx = cmd_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let _ = cmd_tx.send(UiCommand::RejoinVoice {
            channel_id,
            mic_muted,
            sound_muted,
        });
    });
}

async fn worker_main(
    cmd_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    cmd_tx: &mpsc::UnboundedSender<UiCommand>,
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
    // Automatic rejoin after a dropped media connection (network change, sleep).
    let mut voice_rejoin = VoiceRejoin::default();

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
            voice_rejoin.reset();
            session = None;
            events = None;
            closed = None;
            let _ = ev_tx.send(UiEvent::Disconnected(reason));
        }

        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break; };
                let mut rejoin_attempt = false;
                let cmd = match cmd {
                    // A scheduled rejoin is ignored when the user has left or
                    // switched channel in the meantime.
                    UiCommand::RejoinVoice {
                        channel_id,
                        mic_muted,
                        sound_muted,
                    } => {
                        if !voice_rejoin.accepts(channel_id) {
                            continue;
                        }
                        rejoin_attempt = true;
                        UiCommand::JoinVoice {
                            channel_id,
                            mic_muted,
                            sound_muted,
                        }
                    }
                    other => other,
                };
                match cmd {
                    // Already mapped to JoinVoice above; this arm is unreachable.
                    UiCommand::RejoinVoice { .. } => {}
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
                    UiCommand::ConnectWithToken { base_url, token, server_password, recovery_code } => {
                        session = None;
                        events = None;
                        closed = None;
                        let base = sharkord_core::url::normalize_base_url(&base_url);
                        if let Some((s, e, c)) =
                            connect_with_token(ev_tx, base, token, server_password, recovery_code)
                                .await
                        {
                            session = Some(s);
                            events = Some(e);
                            closed = Some(c);
                        }
                    }
                    UiCommand::ResetPassword { base_url, identity, code, password } => {
                        session = None;
                        events = None;
                        closed = None;
                        let base = sharkord_core::url::normalize_base_url(&base_url);
                        match http::reset_password(&base, &identity, &code, &password).await {
                            Ok(ok) => {
                                if let Some((s, e, c)) = connect_with_token(
                                    ev_tx,
                                    base,
                                    ok.token,
                                    None,
                                    ok.recovery_code,
                                )
                                .await
                                {
                                    session = Some(s);
                                    events = Some(e);
                                    closed = Some(c);
                                }
                            }
                            Err(e) => {
                                // The reset error is shown as-is on the login
                                // screen; it must not be mistaken for a failed
                                // saved-token login.
                                let _ = ev_tx.send(UiEvent::ConnectError {
                                    auth_failed: false,
                                    message: e.to_string(),
                                });
                            }
                        }
                    }
                    UiCommand::SelectChannel { channel_id } => {
                        if let Some(s) = session.as_ref() {
                            let trpc = s.trpc().clone();
                            let ev_tx = ev_tx.clone();
                            // Loading history can take seconds on a slow server,
                            // so it must not hold up other commands.
                            tokio::spawn(async move {
                                let result = match trpc
                                    .query(
                                        "messages.get",
                                        Some(sharkord_core::protocol::get_messages_input(channel_id, 100)),
                                    )
                                    .await
                                {
                                    Ok(v) => sharkord_core::protocol::parse_messages_page(v)
                                        .map_err(|e| e.to_string()),
                                    Err(e) => Err(e.to_string()),
                                };
                                match result {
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
                            });
                        }
                    }
                    UiCommand::SendMessage { channel_id, content, reply_to, parent_message_id, files } => {
                        if content.trim().is_empty() && files.is_empty() {
                            continue;
                        }
                        let Some(s) = session.as_ref() else {
                            let _ = ev_tx.send(UiEvent::MessageSendFailed {
                                channel_id,
                                parent_message_id,
                            });
                            continue;
                        };
                        let trpc = s.trpc().clone();
                        if trpc.is_closed() {
                            let _ = ev_tx.send(UiEvent::MessageSendFailed {
                                channel_id,
                                parent_message_id,
                            });
                            continue;
                        }
                        // Uploads can take a long time on a slow server, so the
                        // upload and send run in their own task. The worker loop
                        // keeps handling other commands and events meanwhile.
                        tokio::spawn(send_message_task(
                            trpc,
                            s.base_url.clone(),
                            s.token.clone(),
                            ev_tx.clone(),
                            channel_id,
                            content,
                            reply_to,
                            parent_message_id,
                            files,
                        ));
                    }
                    UiCommand::MarkRead { channel_id } => {
                        if let Some(s) = session.as_ref() {
                            let trpc = s.trpc().clone();
                            tokio::spawn(async move {
                                let _ = trpc
                                    .mutate(
                                        "channels.markAsRead",
                                        Some(sharkord_core::protocol::mark_read_input(channel_id)),
                                    )
                                    .await;
                            });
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
                        if !rejoin_attempt {
                            // A manual join cancels any rejoin still on its way.
                            voice_rejoin.reset();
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
                                    voice_rejoin.reset();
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
                                    let voice_options = voice_engine::VoiceOptions {
                                        mic_bitrate_kbps: prefs.microphone_bitrate_kbps,
                                        stereo_input: prefs.stereo_input,
                                        screen_audio_bitrate_kbps: prefs.screen_audio_bitrate_kbps,
                                        screen_degradation: voice_engine::ScreenDegradation::from_pref(
                                            &prefs.screen_degradation,
                                        ),
                                    };
                                    match voice_engine::spawn_with_state(
                                        s.trpc().clone(),
                                        s.join.own_user_id,
                                        channel_id,
                                        &s.base_url,
                                        Some(prefs.microphone_id).filter(|v| !v.is_empty()),
                                        Some(prefs.playback_id).filter(|v| !v.is_empty()),
                                        prefs.hardware_acceleration,
                                        prefs.adaptive_bitrate,
                                        voice_options,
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
                                    if rejoin_attempt {
                                        if let Some(delay) = voice_rejoin.retry() {
                                            schedule_voice_rejoin(
                                                cmd_tx,
                                                channel_id,
                                                want_mic,
                                                want_sound,
                                                delay,
                                            );
                                        } else {
                                            // Out of attempts: leave the call so
                                            // the UI does not stay in a dead one.
                                            voice_rejoin.reset();
                                            mic_muted = false;
                                            sound_muted = false;
                                            server_muted = false;
                                            let _ = ev_tx.send(UiEvent::VoiceLeft);
                                            let _ = ev_tx.send(UiEvent::ActionError(
                                                tr!(
                                                    "stemme-forbindelsen blev afbrudt og kunne ikke genoprettes",
                                                    "the voice connection was interrupted and could not be re-established"
                                                )
                                                .to_string(),
                                            ));
                                        }
                                    } else {
                                        let _ = ev_tx.send(UiEvent::VoiceJoinFailed(tr_fmt!(
                                            "kunne ikke deltage i stemmekanalen: {e}",
                                            "could not join the voice channel: {e}"
                                        )));
                                    }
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
                        voice_rejoin.reset();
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
                    UiCommand::SetAdaptiveBitrate(on) => {
                        if let Some(eng) = engine.as_ref() {
                            let _ = eng.cmd_tx.send(EngineCommand::SetAdaptiveBitrate(on));
                        }
                    }
                    UiCommand::CheckUpdate { automatic } => {
                        let ev = ev_tx.clone();
                        tokio::spawn(async move {
                            let result = crate::update::check().await;
                            let _ = ev.send(UiEvent::UpdateCheck { automatic, result });
                        });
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
                            spawn_action_mutate(
                                s.trpc().clone(),
                                "voice.sendReaction",
                                Some(json!({ "emoji": emoji })),
                                ev_tx.clone(),
                                "kunne ikke sende stemmereaktionen",
                                "could not send the voice reaction",
                            );
                        }
                    }
                    UiCommand::Disconnect => {
                        if let Some(eng) = engine.take() {
                            eng.shutdown().await;
                        }
                        crate::voice_engine::clear_frames(&frames);
                        joined_channel = None;
                        voice_rejoin.reset();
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
                    UiCommand::RpcMutateForData { key, path, input } => {
                        if let Some(s) = session.as_ref() {
                            let trpc = s.trpc().clone();
                            let ev_tx = ev_tx.clone();
                            tokio::spawn(async move {
                                match trpc.mutate(&path, input).await {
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
                            });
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
                                    match http::uploaded_file_id(&temp) {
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
                                    match http::uploaded_file_id(&temp) {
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
                                match http::uploaded_file_id(&temp) {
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
                            spawn_action_mutate(
                                s.trpc().clone(),
                                "messages.edit",
                                Some(sharkord_core::protocol::edit_message_input(message_id, &text)),
                                ev_tx.clone(),
                                "kunne ikke redigere beskeden",
                                "could not edit the message",
                            );
                        }
                    }
                    UiCommand::DeleteMessage { message_id } => {
                        if let Some(s) = session.as_ref() {
                            spawn_action_mutate(
                                s.trpc().clone(),
                                "messages.delete",
                                Some(json!({ "messageId": message_id })),
                                ev_tx.clone(),
                                "kunne ikke slette beskeden",
                                "could not delete the message",
                            );
                        }
                    }
                    UiCommand::TogglePin { message_id } => {
                        if let Some(s) = session.as_ref() {
                            spawn_action_mutate(
                                s.trpc().clone(),
                                "messages.togglePin",
                                Some(json!({ "messageId": message_id })),
                                ev_tx.clone(),
                                "kunne ikke ændre pin",
                                "could not change the pin",
                            );
                        }
                    }
                    UiCommand::ToggleReaction { message_id, emoji } => {
                        if let Some(s) = session.as_ref() {
                            spawn_action_mutate(
                                s.trpc().clone(),
                                "messages.toggleReaction",
                                Some(json!({ "messageId": message_id, "emoji": emoji })),
                                ev_tx.clone(),
                                "kunne ikke reagere",
                                "could not add the reaction",
                            );
                        }
                    }
                    UiCommand::OpenDm { user_id } => {
                        if let Some(s) = session.as_ref() {
                            let trpc = s.trpc().clone();
                            let ev_tx = ev_tx.clone();
                            tokio::spawn(async move {
                                match trpc.mutate("dms.open", Some(json!({ "userId": user_id }))).await {
                                    Ok(v) => {
                                        if let Some(channel_id) = v.get("channelId").and_then(Value::as_i64) {
                                            let _ = ev_tx.send(UiEvent::DmOpened { channel_id, user_id });
                                        }
                                    }
                                    Err(e) => {
                                        let _ = ev_tx.send(UiEvent::ActionError(tr_fmt!("kunne ikke åbne direkte besked: {e}", "could not open the direct message: {e}")));
                                    }
                                }
                            });
                        }
                    }
                    UiCommand::GetPinned { channel_id } => {
                        if let Some(s) = session.as_ref() {
                            let trpc = s.trpc().clone();
                            let ev_tx = ev_tx.clone();
                            tokio::spawn(async move {
                                match trpc.query("messages.getPinned", Some(json!({ "channelId": channel_id }))).await {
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
                            });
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
                        voice_rejoin.reset();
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
                let lost = matches!(&ev, None | Some(EngineEvent::ConnectionLost));
                if lost {
                    // The engine task ended or the media transport failed. Drop
                    // the engine so the select loop does not spin on the closed
                    // channel.
                    let was_connected = engine.as_ref().is_some_and(|e| e.was_connected());
                    if let Some(eng) = engine.take() {
                        eng.shutdown().await;
                    }
                    crate::voice_engine::clear_frames(&frames);
                    sharing_screen = false;
                    webcam_enabled = false;
                    let _ = ev_tx.send(UiEvent::VoiceEngine(EngineEvent::State {
                        sharing_screen: false,
                        webcam: false,
                    }));
                    let can_rejoin = joined_channel.is_some()
                        && session.as_ref().is_some_and(|s| !s.is_closed());
                    // Only a connection that was up is worth rejoining; a
                    // failed setup would just fail the same way again.
                    let should_rejoin = matches!(&ev, Some(EngineEvent::ConnectionLost))
                        || was_connected;
                    match joined_channel {
                        // A network change or sleep broke the media transports.
                        // Leave on the server and join the same channel again;
                        // screen share and camera have to be started again.
                        Some(channel_id) if can_rejoin && should_rejoin => {
                            if let Some(s) = session.as_ref() {
                                let trpc = s.trpc().clone();
                                tokio::spawn(async move {
                                    let _ = trpc.mutate("voice.leave", None).await;
                                });
                            }
                            // Ignore the server's own-user leave for this rejoin.
                            suppress_own_left_until = Some(
                                tokio::time::Instant::now()
                                    + std::time::Duration::from_secs(6),
                            );
                            if let Some(delay) = voice_rejoin.lost(channel_id) {
                                let _ = ev_tx.send(UiEvent::VoiceEngine(EngineEvent::Status(
                                    tr!(
                                        "stemmen blev afbrudt – genopretter...",
                                        "voice was interrupted – reconnecting..."
                                    )
                                    .to_string(),
                                )));
                                schedule_voice_rejoin(
                                    cmd_tx,
                                    channel_id,
                                    mic_muted,
                                    sound_muted,
                                    delay,
                                );
                            } else {
                                voice_rejoin.reset();
                                joined_channel = None;
                                mic_muted = false;
                                sound_muted = false;
                                server_muted = false;
                                let _ = ev_tx.send(UiEvent::VoiceLeft);
                                let _ = ev_tx.send(UiEvent::ActionError(
                                    tr!(
                                        "stemme-forbindelsen blev afbrudt og kunne ikke genoprettes",
                                        "the voice connection was interrupted and could not be re-established"
                                    )
                                    .to_string(),
                                ));
                            }
                        }
                        // Engine setup failed before the media connection was up:
                        // leave the call instead of showing one without media.
                        Some(_) if can_rejoin => {
                            if let Some(s) = session.as_ref() {
                                let trpc = s.trpc().clone();
                                tokio::spawn(async move {
                                    let _ = trpc.mutate("voice.leave", None).await;
                                });
                            }
                            suppress_own_left_until = Some(
                                tokio::time::Instant::now()
                                    + std::time::Duration::from_secs(6),
                            );
                            voice_rejoin.reset();
                            joined_channel = None;
                            mic_muted = false;
                            sound_muted = false;
                            server_muted = false;
                            let _ = ev_tx.send(UiEvent::VoiceLeft);
                            if !engine_reported_error {
                                let _ = ev_tx.send(UiEvent::ActionError(
                                    tr!("stemme-forbindelsen blev afbrudt", "the voice connection was interrupted").to_string(),
                                ));
                            }
                        }
                        Some(_) => {}
                        None => {
                            if !engine_reported_error {
                                let _ = ev_tx.send(UiEvent::ActionError(
                                    tr!("stemme-forbindelsen blev afbrudt", "the voice connection was interrupted").to_string(),
                                ));
                            }
                        }
                    }
                }
                if let Some(ev) = ev.filter(|e| !matches!(e, EngineEvent::ConnectionLost)) {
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
    use super::{is_auth_error, VoiceRejoin};
    use std::time::Duration;

    #[test]
    fn voice_rejoin_budget_and_target() {
        let mut rejoin = VoiceRejoin::default();
        assert!(!rejoin.accepts(7));

        // A loss schedules the first attempt after 1 s for that channel only.
        assert_eq!(rejoin.lost(7), Some(Duration::from_secs(1)));
        assert!(rejoin.accepts(7));
        assert!(!rejoin.accepts(8));

        // Failed attempts back off and stop after VOICE_REJOIN_MAX attempts.
        assert_eq!(rejoin.retry(), Some(Duration::from_secs(3)));
        assert!(rejoin.accepts(7));
        assert_eq!(rejoin.retry(), Some(Duration::from_secs(4)));
        assert_eq!(rejoin.retry(), None);

        // After a reset (joined, left, disconnected, gave up) stale retries
        // are ignored and a new loss starts again at one attempt.
        rejoin.reset();
        assert!(!rejoin.accepts(7));
        assert_eq!(rejoin.lost(7), Some(Duration::from_secs(1)));
    }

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
