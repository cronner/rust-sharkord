use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use sharkord_core::protocol::{self, TrpcIncoming};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::interval;
use tokio_tungstenite::tungstenite::Message as WsMessage;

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
}

impl TrpcClient {
    /// Connect, send the connection params (JWT), and start reader/writer tasks.
    pub async fn connect(url: &str, token: &str) -> Result<Arc<TrpcClient>, TrpcError> {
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

        // Writer
        tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if sink.send(msg).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        // Keep-alive ping (the server also pings us)
        let out_keep = out_tx.clone();
        tokio::spawn(async move {
            let mut tick = interval(Duration::from_secs(25));
            tick.tick().await;
            loop {
                tick.tick().await;
                if out_keep.send(WsMessage::Text("PING".into())).is_err() {
                    break;
                }
            }
        });

        // Reader
        let out_reader = out_tx.clone();
        let pending_r = pending.clone();
        let subs_r = subs.clone();
        tokio::spawn(async move {
            let mut reason = "forbindelsen blev lukket".to_string();
            while let Some(item) = stream.next().await {
                match item {
                    Ok(WsMessage::Text(text)) => match protocol::parse_incoming(text.as_str()) {
                        TrpcIncoming::Ping => {
                            let _ = out_reader.send(WsMessage::Text("PONG".into()));
                        }
                        TrpcIncoming::Pong
                        | TrpcIncoming::Reconnect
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
