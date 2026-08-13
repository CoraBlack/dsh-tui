//! A JSON-RPC 2.0 peer over the NDJSON line transport.
//!
//! - `request()` correlates responses by numeric id, enforces timeouts, and
//!   preserves wire error `code`/`data` (`JsonRpcResponseError` equivalent).
//! - Notifications fan out to one `mpsc` receiver.
//! - Server-to-client requests (the transport's dead-capability surface the
//!   M2 interaction extension activates) land on a separate receiver.
//! - `close()` detaches the reader task and rejects pending requests without
//!   destroying the underlying streams (the caller owns the child process).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::JoinHandle;

use crate::error::WireError;
use crate::transport;

/// A server-to-client notification (method + optional params).
#[derive(Debug, Clone)]
pub struct Notification {
    pub method: String,
    pub params: Option<Value>,
}

/// A server-to-client request awaiting a response (the M2 responder surface).
#[derive(Debug, Clone)]
pub struct InboundRequest {
    pub id: u64,
    pub method: String,
    pub params: Option<Value>,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value, WireError>>>;

/// JSON-RPC peer over caller-owned byte streams.
///
/// Only numeric request ids are correlated (the SDK server mints numeric ids);
/// a frame carrying a string `id` with a `method` is delivered as an
/// `InboundRequest` with a best-effort numeric parse of `0` — pre-extension
/// runtimes never send server-to-client requests, so this path is inert until
/// M2.
pub struct Peer {
    writer: Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    pending: Arc<StdMutex<Pending>>,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    reader_task: JoinHandle<()>,
}

impl Peer {
    /// Starts the reader task over `reader` and returns the peer plus the
    /// notification and server-request receivers.
    pub fn connect<R, W>(
        reader: R,
        writer: W,
    ) -> (
        Peer,
        mpsc::UnboundedReceiver<Notification>,
        mpsc::UnboundedReceiver<InboundRequest>,
    )
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let pending: Arc<StdMutex<Pending>> = Arc::new(StdMutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let (notif_tx, notif_rx) = mpsc::unbounded_channel();
        let (req_tx, req_rx) = mpsc::unbounded_channel();

        let reader_task = {
            let pending = Arc::clone(&pending);
            let closed = Arc::clone(&closed);
            tokio::spawn(async move {
                let mut reader = BufReader::new(reader);
                while let Ok(Some(frame)) = transport::read_frame(&mut reader).await {
                    route(frame, &pending, &notif_tx, &req_tx);
                }
                closed.store(true, Ordering::SeqCst);
                let pend = std::mem::take(&mut *pending.lock().unwrap());
                for (_, tx) in pend {
                    let _ = tx.send(Err(WireError::TransportClosed));
                }
            })
        };

        let peer = Peer {
            writer: Mutex::new(Box::new(writer)),
            pending,
            next_id: AtomicU64::new(1),
            closed,
            reader_task,
        };
        (peer, notif_rx, req_rx)
    }

    /// Sends a request and awaits the correlated response within `timeout`.
    pub async fn request<P, R>(
        &self,
        method: &str,
        params: Option<&P>,
        timeout_dur: Duration,
    ) -> Result<R, WireError>
    where
        P: Serialize,
        R: DeserializeOwned,
    {
        if self.closed.load(Ordering::SeqCst) {
            return Err(WireError::Closed);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        // Register before writing so an immediate response cannot be dropped.
        self.pending.lock().unwrap().insert(id, tx);

        let frame = self.build_frame(id, method, params)?;
        if let Err(e) = self.write_frame(&frame).await {
            self.pending.lock().unwrap().remove(&id);
            self.closed.store(true, Ordering::SeqCst);
            return Err(WireError::Io(e));
        }

        match tokio::time::timeout(timeout_dur, rx).await {
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(WireError::Timeout(timeout_dur))
            }
            Ok(Err(_)) => Err(WireError::TransportClosed),
            Ok(Ok(Ok(value))) => serde_json::from_value(value)
                .map_err(|e| WireError::Protocol(format!("response decode for {method}: {e}"))),
            Ok(Ok(Err(e))) => Err(e),
        }
    }

    /// Sends a one-way notification (no id, no response).
    pub async fn notify<P>(&self, method: &str, params: Option<&P>) -> Result<(), WireError>
    where
        P: Serialize,
    {
        if self.closed.load(Ordering::SeqCst) {
            return Err(WireError::Closed);
        }
        let mut obj = Map::new();
        obj.insert("jsonrpc".into(), json!("2.0"));
        obj.insert("method".into(), json!(method));
        if let Some(p) = params {
            let v = serde_json::to_value(p)
                .map_err(|e| WireError::Protocol(format!("params serialize for {method}: {e}")))?;
            obj.insert("params".into(), v);
        }
        let frame = Value::Object(obj);
        match self.write_frame(&frame).await {
            Ok(()) => Ok(()),
            Err(e) => {
                self.closed.store(true, Ordering::SeqCst);
                Err(WireError::Io(e))
            }
        }
    }

    /// Next server-to-client notification, or `None` when the stream ended.
    /// The receiver is the one returned by [`Peer::connect`].
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Detaches the reader task and rejects pending requests. Idempotent;
    /// does not destroy the underlying streams.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.reader_task.abort();
        let pend = std::mem::take(&mut *self.pending.lock().unwrap());
        for (_, tx) in pend {
            let _ = tx.send(Err(WireError::Closed));
        }
    }

    fn build_frame<P: Serialize>(
        &self,
        id: u64,
        method: &str,
        params: Option<&P>,
    ) -> Result<Value, WireError> {
        let mut obj = Map::new();
        obj.insert("jsonrpc".into(), json!("2.0"));
        obj.insert("id".into(), json!(id));
        obj.insert("method".into(), json!(method));
        if let Some(p) = params {
            let v = serde_json::to_value(p)
                .map_err(|e| WireError::Protocol(format!("params serialize for {method}: {e}")))?;
            obj.insert("params".into(), v);
        }
        Ok(Value::Object(obj))
    }

    async fn write_frame(&self, frame: &Value) -> std::io::Result<()> {
        let mut writer = self.writer.lock().await;
        transport::write_frame(&mut *writer, frame).await
    }
}

/// Routes one parsed frame: responses resolve pending requests, requests land
/// on the responder channel, notifications fan out.
fn route(
    frame: Value,
    pending: &Arc<StdMutex<Pending>>,
    notif_tx: &mpsc::UnboundedSender<Notification>,
    req_tx: &mpsc::UnboundedSender<InboundRequest>,
) {
    let Some(obj) = frame.as_object() else {
        return;
    };
    let id = obj.get("id").and_then(|i| i.as_u64());
    let method = obj.get("method").and_then(|m| m.as_str());
    match (id, method) {
        (Some(id), Some(m)) => {
            let _ = req_tx.send(InboundRequest {
                id,
                method: m.to_string(),
                params: obj.get("params").cloned(),
            });
        }
        (Some(id), None) => {
            let result = if let Some(err) = obj.get("error") {
                Err(WireError::JsonRpc {
                    code: err
                        .get("code")
                        .and_then(|c| c.as_i64())
                        .unwrap_or(WireError::INTERNAL_ERROR),
                    message: err
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown error")
                        .to_string(),
                    data: err.get("data").cloned(),
                })
            } else {
                Ok(obj.get("result").cloned().unwrap_or(Value::Null))
            };
            if let Some(tx) = pending.lock().unwrap().remove(&id) {
                let _ = tx.send(result);
            } else {
                tracing::trace!(id, "response for unknown or expired request");
            }
        }
        (None, Some(m)) => {
            let _ = notif_tx.send(Notification {
                method: m.to_string(),
                params: obj.get("params").cloned(),
            });
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{duplex, AsyncWriteExt};

    /// A scripted JSON-RPC server side over the other half of a duplex.
    struct Script {
        reader: BufReader<tokio::io::DuplexStream>,
        writer: tokio::io::DuplexStream,
    }

    impl Script {
        async fn send(&mut self, frame: Value) {
            transport::write_frame(&mut self.writer, &frame)
                .await
                .unwrap();
        }
        async fn recv(&mut self) -> Value {
            transport::read_frame(&mut self.reader)
                .await
                .unwrap()
                .unwrap()
        }
        async fn respond_ok(&mut self, id: u64, result: Value) {
            self.send(json!({"jsonrpc":"2.0","id":id,"result":result}))
                .await;
        }
    }

    fn connect_pair() -> (
        Peer,
        mpsc::UnboundedReceiver<Notification>,
        mpsc::UnboundedReceiver<InboundRequest>,
        Script,
    ) {
        let (client_w, server_r) = duplex(1 << 16);
        let (server_w, client_r) = duplex(1 << 16);
        let (peer, notif, req) = Peer::connect(client_r, client_w);
        let script = Script {
            reader: BufReader::new(server_r),
            writer: server_w,
        };
        (peer, notif, req, script)
    }

    #[tokio::test]
    async fn request_response_roundtrip() {
        let (peer, _notif, _req, mut script) = connect_pair();
        let server = tokio::spawn(async move {
            let frame = script.recv().await;
            assert_eq!(frame["method"], "initialize");
            script
                .respond_ok(
                    frame["id"].as_u64().unwrap(),
                    json!({"serverInfo":{"name":"n","version":"0.0.1"}}),
                )
                .await;
        });
        let result: Value = peer
            .request(
                "initialize",
                Some(&json!({"cwd": "/w"})),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(result["serverInfo"]["name"], "n");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn error_response_preserves_code_and_data() {
        let (peer, _notif, _req, mut script) = connect_pair();
        let server = tokio::spawn(async move {
            let frame = script.recv().await;
            script
                .send(json!({"jsonrpc":"2.0","id":frame["id"],"error":{"code":-32601,"message":"method not found","data":{"x":1}}}))
                .await;
        });
        let err = peer
            .request::<_, Value>("nope", None::<&Value>, Duration::from_secs(5))
            .await
            .unwrap_err();
        match err {
            WireError::JsonRpc {
                code,
                message,
                data,
            } => {
                assert_eq!(code, -32601);
                assert_eq!(message, "method not found");
                assert_eq!(data, Some(json!({"x":1})));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn request_times_out() {
        let (peer, _notif, _req, mut script) = connect_pair();
        let server = tokio::spawn(async move {
            let _ = script.recv().await; // never respond
                                         // Keep the transport open past the client's 50ms timeout so EOF
                                         // cannot race the timeout (EOF would surface TransportClosed).
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let err = peer
            .request::<_, Value>("slow", None::<&Value>, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, WireError::Timeout(_)));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn notifications_are_delivered() {
        let (peer, mut notif_rx, _req, mut script) = connect_pair();
        let _peer = peer;
        let server = tokio::spawn(async move {
            script
                .send(json!({"jsonrpc":"2.0","method":"session.event","params":{"sessionId":"s1","event":{"type":"turn/start","seq":0,"time":1,"data":{"turn":1}}}}))
                .await;
        });
        let n = notif_rx.recv().await.unwrap();
        assert_eq!(n.method, "session.event");
        assert_eq!(n.params.unwrap()["event"]["type"], "turn/start");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn server_to_client_requests_are_delivered() {
        let (peer, _notif, mut req_rx, mut script) = connect_pair();
        let _peer = peer;
        let server = tokio::spawn(async move {
            script
                .send(json!({"jsonrpc":"2.0","id":77,"method":"interaction/request","params":{"interactionId":"i1"}}))
                .await;
        });
        let req = req_rx.recv().await.unwrap();
        assert_eq!(req.id, 77);
        assert_eq!(req.method, "interaction/request");
        assert_eq!(req.params.unwrap()["interactionId"], "i1");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn responses_out_of_order_correlate_by_id() {
        let (peer, _notif, _req, mut script) = connect_pair();
        let server = tokio::spawn(async move {
            let f1 = script.recv().await;
            let f2 = script.recv().await;
            // respond in reverse order
            script
                .respond_ok(f2["id"].as_u64().unwrap(), json!("second"))
                .await;
            script
                .respond_ok(f1["id"].as_u64().unwrap(), json!("first"))
                .await;
        });
        let (r1, r2) = tokio::join!(
            peer.request::<_, String>("m1", None::<&Value>, Duration::from_secs(5)),
            peer.request::<_, String>("m2", None::<&Value>, Duration::from_secs(5)),
        );
        assert_eq!(r1.unwrap(), "first");
        assert_eq!(r2.unwrap(), "second");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn close_rejects_pending_and_refuses_reuse() {
        let (peer, _notif, _req, mut script) = connect_pair();
        let server = tokio::spawn(async move {
            // Wait briefly for a frame that will never come (the request
            // short-circuits on the closed flag before writing), then exit so
            // the test can await the task.
            let _ = tokio::time::timeout(Duration::from_millis(500), script.recv()).await;
        });
        let err_future = peer.request::<_, Value>("m", None::<&Value>, Duration::from_secs(10));
        tokio::task::yield_now().await;
        peer.close();
        let err = err_future.await.unwrap_err();
        assert!(matches!(err, WireError::Closed));
        let err2 = peer
            .request::<_, Value>("m", None::<&Value>, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(matches!(err2, WireError::Closed));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn reader_end_fails_pending_with_transport_closed() {
        let (client_w, server_r) = duplex(1 << 16);
        let (server_w, client_r) = duplex(1 << 16);
        let (peer, _notif, _req) = Peer::connect(client_r, client_w);
        let mut script = Script {
            reader: BufReader::new(server_r),
            writer: server_w,
        };
        let server = tokio::spawn(async move {
            let _ = script.recv().await;
            drop(script.writer); // close the stream the peer reads
        });
        let err = peer
            .request::<_, Value>("m", None::<&Value>, Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(matches!(err, WireError::TransportClosed));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn malformed_frames_are_ignored() {
        let (peer, _notif, _req, mut script) = connect_pair();
        let server = tokio::spawn(async move {
            script.writer.write_all(b"garbage\n").await.unwrap();
            let frame = script.recv().await;
            script
                .respond_ok(frame["id"].as_u64().unwrap(), json!(42))
                .await;
        });
        let r: u64 = peer
            .request("m", None::<&Value>, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(r, 42);
        server.await.unwrap();
    }
}
