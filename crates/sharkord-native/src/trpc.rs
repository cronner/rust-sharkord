use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use sharkord_core::protocol::{self, TrpcIncoming};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Client keep-alive ping interval.
const PING_INTERVAL: Duration = Duration::from_secs(25);
/// Close the connection when nothing has been received from the server for
/// this long. This catches sleep/resume and dropped network links, where the
/// TCP connection can stay half-open for minutes. The client pings every 25 s,
/// so 90 s allows several missed replies before the link is declared dead.
const SERVER_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// Give up on a WebSocket write that blocks this long.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, thiserror::Error)]
pub enum TrpcError {
    #[error("ikke forbundet: {0}")]
    Disconnected(String),
    #[error("{code}: {message}")]
    Server { code: String, message: String },
    #[error("tidsudløb for forespørgsel")]
    Timeout,
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, TrpcError>>>>>;
type SubMap = Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Result<Value, TrpcError>>>>>;

pub type SubscriptionReceiver = mpsc::UnboundedReceiver<Result<Value, TrpcError>>;

/// tRPC v11 client over a single WebSocket, compatible with `@trpc/server` ws adapter.
pub struct TrpcClient {
    out_tx: mpsc::UnboundedSender<WsMessage>,
    next_id: AtomicU64,
    pending: PendingMap,
    subs: SubMap,
    closed: watch::Receiver<Option<String>>,
    /// Keeps the shutdown sender alive; dropping the client stops all tasks.
    _shutdown: Arc<watch::Sender<bool>>,
}

impl TrpcClient {
    /// Connect, send the connection params (JWT), and start reader/writer tasks.
    pub async fn connect(url: &str, token: &str) -> Result<Arc<TrpcClient>, TrpcError> {
        Self::connect_with_idle_timeout(url, token, SERVER_IDLE_TIMEOUT).await
    }

    async fn connect_with_idle_timeout(
        url: &str,
        token: &str,
        idle_timeout: Duration,
    ) -> Result<Arc<TrpcClient>, TrpcError> {
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| TrpcError::Disconnected(e.to_string()))?;
        let (mut sink, mut stream) = ws.split();

        sink.send(WsMessage::Text(
            protocol::connection_params_frame(token).into(),
        ))
        .await
        .map_err(|e| TrpcError::Disconnected(e.to_string()))?;

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let subs: SubMap = Arc::new(Mutex::new(HashMap::new()));
        let (closed_tx, closed_rx) = watch::channel::<Option<String>>(None);
        // One shutdown signal shared by the tasks. The reader sets it when the
        // connection ends; dropping the client sets it as well, so a timed-out
        // or replaced connection never leaves a socket or ping task behind.
        let (shutdown_tx, _) = watch::channel(false);
        let shutdown_tx = Arc::new(shutdown_tx);

        // Writer. A blocked write closes the socket so the reader can report
        // the disconnect instead of queueing frames forever.
        let mut shutdown_writer = shutdown_tx.subscribe();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg = out_rx.recv() => {
                        let Some(msg) = msg else { break };
                        match tokio::time::timeout(WRITE_TIMEOUT, sink.send(msg)).await {
                            Ok(Ok(())) => {}
                            _ => break,
                        }
                    }
                    _ = shutdown_writer.changed() => break,
                }
            }
            let _ = sink.close().await;
        });

        // Keep-alive ping (the server also pings us). Delay instead of Burst so
        // a sleep/resume does not send a burst of pings.
        let out_keep = out_tx.clone();
        let mut shutdown_ping = shutdown_tx.subscribe();
        tokio::spawn(async move {
            let mut tick = interval(PING_INTERVAL);
            tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        if out_keep.send(WsMessage::Text("PING".into())).is_err() {
                            break;
                        }
                    }
                    _ = shutdown_ping.changed() => break,
                }
            }
        });

        // Reader
        let out_reader = out_tx.clone();
        let shutdown_reader = shutdown_tx.clone();
        let pending_r = pending.clone();
        let subs_r = subs.clone();
        tokio::spawn(async move {
            let mut reason = "forbindelsen blev lukket".to_string();
            loop {
                let item = match tokio::time::timeout(idle_timeout, stream.next()).await {
                    Ok(Some(item)) => item,
                    Ok(None) => break,
                    Err(_) => {
                        reason = "ingen svar fra serveren".to_string();
                        break;
                    }
                };
                match item {
                    Ok(WsMessage::Text(text)) => match protocol::parse_incoming(text.as_str()) {
                        TrpcIncoming::Ping => {
                            let _ = out_reader.send(WsMessage::Text("PONG".into()));
                        }
                        TrpcIncoming::Reconnect => {
                            // The server asks clients to reconnect (for example
                            // before a restart). Closing makes the UI reconnect.
                            reason = "serveren bad om genforbindelse".to_string();
                            break;
                        }
                        TrpcIncoming::Pong
                        | TrpcIncoming::Ignore
                        | TrpcIncoming::Started { .. } => {}
                        TrpcIncoming::Data { id, data } => {
                            let sub_tx = subs_r.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
                            if let Some(tx) = sub_tx {
                                let _ = tx.send(Ok(data));
                            } else if let Some(tx) = pending_r.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                                let _ = tx.send(Ok(data));
                            }
                        }
                        TrpcIncoming::Stopped { id } => {
                            subs_r.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                        }
                        TrpcIncoming::Error { id: Some(id), code, message } => {
                            let err = TrpcError::Server { code, message };
                            let sub_tx = subs_r.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                            if let Some(tx) = sub_tx {
                                let _ = tx.send(Err(err));
                            } else if let Some(tx) = pending_r.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                                let _ = tx.send(Err(err));
                            }
                        }
                        TrpcIncoming::Error { id: None, code, message } => {
                            reason = format!("{code}: {message}");
                            break;
                        }
                    },
                    Ok(WsMessage::Close(frame)) => {
                        if let Some(f) = frame {
                            reason = format!(
                                "lukket ({}): {}",
                                u16::from(f.code),
                                &*f.reason
                            );
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        reason = e.to_string();
                        break;
                    }
                }
            }

            // Stop the writer and ping task; the writer closes the socket.
            shutdown_reader.send_replace(true);
            let mut p = pending_r.lock().unwrap_or_else(|e| e.into_inner());
            for (_, tx) in p.drain() {
                let _ = tx.send(Err(TrpcError::Disconnected(reason.clone())));
            }
            drop(p);
            subs_r.lock().unwrap_or_else(|e| e.into_inner()).clear();
            let _ = closed_tx.send(Some(reason));
        });

        Ok(Arc::new(TrpcClient {
            out_tx,
            next_id: AtomicU64::new(1),
            pending,
            subs,
            closed: closed_rx,
            _shutdown: shutdown_tx,
        }))
    }

    fn close_reason(&self) -> String {
        self.closed
            .borrow()
            .clone()
            .unwrap_or_else(|| "forbindelsen blev lukket".to_string())
    }

    pub fn is_closed(&self) -> bool {
        self.closed.borrow().is_some()
    }

    pub fn closed_receiver(&self) -> watch::Receiver<Option<String>> {
        self.closed.clone()
    }

    pub async fn query(&self, path: &str, input: Option<Value>) -> Result<Value, TrpcError> {
        self.call("query", path, input).await
    }

    pub async fn mutate(&self, path: &str, input: Option<Value>) -> Result<Value, TrpcError> {
        self.call("mutation", path, input).await
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        input: Option<Value>,
    ) -> Result<Value, TrpcError> {
        if self.is_closed() {
            return Err(TrpcError::Disconnected(self.close_reason()));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);

        let frame = if method == "mutation" {
            protocol::mutation_frame(id, path, input)
        } else {
            protocol::query_frame(id, path, input)
        };
        if self.out_tx.send(WsMessage::Text(frame.into())).is_err() {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(TrpcError::Disconnected("writer stopped".to_string()));
        }

        match tokio::time::timeout(Duration::from_secs(30), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(TrpcError::Disconnected("forbindelsen blev lukket".to_string())),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                Err(TrpcError::Timeout)
            }
        }
    }

    /// Start a subscription. Data messages arrive on the returned receiver; the
    /// receiver ends when the subscription stops or the connection closes.
    pub fn subscribe(
        &self,
        path: &str,
        input: Option<Value>,
    ) -> Result<SubscriptionReceiver, TrpcError> {
        if self.is_closed() {
            return Err(TrpcError::Disconnected(self.close_reason()));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        self.subs.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);

        let frame = protocol::subscription_frame(id, path, input);
        if self.out_tx.send(WsMessage::Text(frame.into())).is_err() {
            self.subs.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return Err(TrpcError::Disconnected("writer stopped".to_string()));
        }
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;

    /// Local WebSocket server. It reads the connection params frame, sends
    /// `reply` if set, and then stays open without sending anything else. The
    /// returned receiver fires when the client closes the socket.
    async fn start_server(
        reply: Option<&'static str>,
    ) -> (String, tokio::sync::oneshot::Receiver<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut rx) = ws.split();
            let _ = rx.next().await;
            if let Some(text) = reply {
                let _ = sink.send(WsMessage::Text(text.into())).await;
            }
            while let Some(Ok(_)) = rx.next().await {}
            let _ = closed_tx.send(());
        });
        (format!("ws://{addr}/?connectionParams=1"), closed_rx)
    }

    #[tokio::test]
    async fn silent_server_triggers_idle_timeout() {
        let (url, server_closed) = start_server(None).await;
        let client = TrpcClient::connect_with_idle_timeout(&url, "tok", Duration::from_millis(150))
            .await
            .expect("connect");
        let mut closed = client.closed_receiver();
        tokio::time::timeout(Duration::from_secs(2), closed.changed())
            .await
            .expect("closed within 2 s")
            .expect("watch changed");
        assert_eq!(closed.borrow().as_deref(), Some("ingen svar fra serveren"));
        assert!(client.is_closed());
        let err = client.query("messages.get", None).await;
        assert!(matches!(err, Err(TrpcError::Disconnected(_))));
        // The socket must really close, not just the client-side state.
        tokio::time::timeout(Duration::from_secs(2), server_closed)
            .await
            .expect("server saw the close within 2 s")
            .expect("server close signal");
    }

    #[tokio::test]
    async fn server_reconnect_frame_closes_connection() {
        let (url, server_closed) = start_server(Some(r#"{"method":"reconnect"}"#)).await;
        let client = TrpcClient::connect_with_idle_timeout(&url, "tok", Duration::from_secs(5))
            .await
            .expect("connect");
        let mut closed = client.closed_receiver();
        tokio::time::timeout(Duration::from_secs(2), closed.changed())
            .await
            .expect("closed within 2 s")
            .expect("watch changed");
        assert!(closed
            .borrow()
            .as_deref()
            .is_some_and(|r| r.contains("genforbindelse")));
        tokio::time::timeout(Duration::from_secs(2), server_closed)
            .await
            .expect("server saw the close within 2 s")
            .expect("server close signal");
    }
}
