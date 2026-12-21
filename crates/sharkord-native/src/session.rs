use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sharkord_core::model::*;
use sharkord_core::protocol;
use sharkord_core::state::{SessionEvent, SubscriptionKind};
use sharkord_core::url;
use tokio::sync::{mpsc, watch};

use crate::error::NetError;
use crate::http::{self, ServerInfo};
use crate::trpc::TrpcClient;

/// Upper limit for the whole login sequence (HTTP /info, WebSocket connect,
/// handshake and join) so a hanging server fails with a clear error.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(25);

pub use sharkord_core::protocol::{Handshake, CLIENT_VERSION};

pub struct Session {
    trpc: Arc<TrpcClient>,
    pub join: JoinData,
    pub info: Option<ServerInfo>,
    pub handshake: Handshake,
    pub base_url: String,
    pub token: String,
}

fn spawn_sub(
    trpc: &Arc<TrpcClient>,
    kind: SubscriptionKind,
    tx: &mpsc::UnboundedSender<SessionEvent>,
) {
    let Ok(mut rx) = trpc.subscribe(kind.path(), None) else {
        return;
    };
    let tx = tx.clone();
    tokio::spawn(async move {
        while let Some(item) = rx.recv().await {
            match item {
                Ok(value) => {
                    if let Some(ev) = kind.map(value) {
                        if tx.send(ev).is_err() {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });
}

impl Session {
    /// Log in over WebSocket, run the handshake and join the server.
    ///
    /// Returns the session, a stream of live server events, and a watch that
    /// turns `Some(reason)` when the connection closes.
    pub async fn connect(
        base_url: &str,
        token: &str,
        server_password: Option<&str>,
        locale: &str,
    ) -> Result<
        (
            Session,
            mpsc::UnboundedReceiver<SessionEvent>,
            watch::Receiver<Option<String>>,
        ),
        NetError,
    > {
        tokio::time::timeout(
            CONNECT_TIMEOUT,
            Self::connect_inner(base_url, token, server_password, locale),
        )
        .await
        .map_err(|_| NetError::ConnectTimeout)?
    }

    async fn connect_inner(
        base_url: &str,
        token: &str,
        server_password: Option<&str>,
        locale: &str,
    ) -> Result<
        (
            Session,
            mpsc::UnboundedReceiver<SessionEvent>,
            watch::Receiver<Option<String>>,
        ),
        NetError,
    > {
        let base = url::normalize_base_url(base_url);
        // /info is optional and must not hold up the login when it is slow.
        let info = tokio::time::timeout(Duration::from_secs(3), http::fetch_info(&base))
            .await
            .ok()
            .and_then(|r| r.ok());
        let ws = url::ws_url(&base);
        let trpc = TrpcClient::connect(&ws, token).await?;

        let hs_value = trpc.query("others.handshake", None).await?;
        let handshake = protocol::parse_handshake(hs_value)?;

        if handshake.has_password && server_password.map_or(true, |p| p.is_empty()) {
            return Err(NetError::Core(sharkord_core::CoreError::NeedsServerPassword {
                handshake_hash: handshake.handshake_hash.clone(),
            }));
        }

        let input = protocol::join_server_input(&handshake.handshake_hash, server_password, locale);
        let join_value = trpc.query("others.joinServer", Some(input)).await?;
        let join = protocol::parse_join(join_value)?;

        let (event_tx, event_rx) = mpsc::unbounded_channel::<SessionEvent>();
        for kind in SubscriptionKind::ALL {
            spawn_sub(&trpc, kind, &event_tx);
        }

        let closed = trpc.closed_receiver();
        Ok((
            Session {
                trpc,
                join,
                info,
                handshake,
                base_url: base,
                token: token.to_string(),
            },
            event_rx,
            closed,
        ))
    }

    pub async fn get_messages(
        &self,
        channel_id: i64,
        limit: i64,
    ) -> Result<Vec<Message>, NetError> {
        let value = self
            .trpc
            .query(
                "messages.get",
                Some(protocol::get_messages_input(channel_id, limit)),
            )
            .await?;
        Ok(protocol::parse_messages_page(value)?)
    }

    pub async fn send_message(&self, channel_id: i64, text: &str) -> Result<i64, NetError> {
        self.send_message_full(channel_id, text, None, None).await
    }

    pub async fn send_message_full(
        &self,
        channel_id: i64,
        text: &str,
        reply_to_message_id: Option<i64>,
        parent_message_id: Option<i64>,
    ) -> Result<i64, NetError> {
        self.send_message_with_files(channel_id, text, reply_to_message_id, parent_message_id, &[])
            .await
    }

    /// Send a message with uploaded temporary file ids (from `http::upload_file`).
    pub async fn send_message_with_files(
        &self,
        channel_id: i64,
        text: &str,
        reply_to_message_id: Option<i64>,
        parent_message_id: Option<i64>,
        files: &[String],
    ) -> Result<i64, NetError> {
        let value = self
            .trpc
            .mutate(
                "messages.send",
                Some(protocol::send_message_input_with_files(
                    channel_id,
                    text,
                    reply_to_message_id,
                    parent_message_id,
                    files,
                )),
            )
            .await?;
        Ok(value.as_i64().unwrap_or(0))
    }

    pub async fn get_thread_messages(
        &self,
        parent_message_id: i64,
    ) -> Result<Vec<Message>, NetError> {
        let value = self
            .trpc
            .query(
                "messages.getThread",
                Some(protocol::get_thread_input(parent_message_id)),
            )
            .await?;
        Ok(protocol::parse_messages_page(value)?)
    }

    pub async fn mark_as_read(&self, channel_id: i64) -> Result<(), NetError> {
        self.trpc
            .mutate("channels.markAsRead", Some(protocol::mark_read_input(channel_id)))
            .await?;
        Ok(())
    }

    /// Join a voice channel on the server. Returns the router RTP capabilities
    /// needed to set up the media transport.
    pub async fn join_voice(&self, channel_id: i64) -> Result<Value, NetError> {
        self.join_voice_with_state(channel_id, false, false).await
    }

    /// Join a voice channel with the microphone/sound mute state chosen before
    /// joining, so the server knows it from the first moment.
    pub async fn join_voice_with_state(
        &self,
        channel_id: i64,
        mic_muted: bool,
        sound_muted: bool,
    ) -> Result<Value, NetError> {
        let value = self
            .trpc
            .mutate(
                "voice.join",
                Some(json!({
                    "channelId": channel_id,
                    "state": { "micMuted": mic_muted, "soundMuted": sound_muted },
                })),
            )
            .await?;
        Ok(value)
    }

    pub async fn leave_voice(&self) -> Result<(), NetError> {
        self.trpc.mutate("voice.leave", None).await?;
        Ok(())
    }

    pub fn trpc(&self) -> &Arc<TrpcClient> {
        &self.trpc
    }

    pub fn is_closed(&self) -> bool {
        self.trpc.is_closed()
    }
}
