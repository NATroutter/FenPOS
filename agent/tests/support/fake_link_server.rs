//! A stand-in for the server's agent link: a loopback WebSocket listener built on the server side
//! of `tokio-tungstenite`.
//!
//! Everything interesting about the link happens after the handshake: whether a ping is still
//! answered while a frame is being handled, what an oversized frame does, and what close code 4003
//! stops. This accepts any number of connections, one after another, so a reconnect can be
//! watched arriving. Whatever the test sends goes to the most recent connection.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use fenpos_agent::store::IdentityStore;
use fenpos_agent::store::identity::AgentIdentity;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// What the client put in its upgrade request.
#[derive(Debug, Clone)]
pub struct Upgrade {
    pub path: String,
    pub authorization: Option<String>,
    pub user_agent: Option<String>,
}

/// A close frame the client sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientClose {
    pub code: u16,
    pub reason: String,
}

struct Shared {
    connections: AtomicUsize,
    current: Mutex<Option<mpsc::UnboundedSender<Message>>>,
    upgrades: Mutex<Vec<Upgrade>>,
    received: Mutex<Vec<String>>,
}

pub struct FakeLinkServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    frames: tokio::sync::Mutex<mpsc::UnboundedReceiver<String>>,
    pongs: tokio::sync::Mutex<mpsc::UnboundedReceiver<()>>,
    closes: tokio::sync::Mutex<mpsc::UnboundedReceiver<ClientClose>>,
    task: JoinHandle<()>,
}

impl FakeLinkServer {
    pub async fn start() -> FakeLinkServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::new(Shared {
            connections: AtomicUsize::new(0),
            current: Mutex::new(None),
            upgrades: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
        });
        let (frames_tx, frames) = mpsc::unbounded_channel();
        let (pongs_tx, pongs) = mpsc::unbounded_channel();
        let (closes_tx, closes) = mpsc::unbounded_channel();

        let accepting = shared.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let shared = accepting.clone();
                let frames_tx = frames_tx.clone();
                let pongs_tx = pongs_tx.clone();
                let closes_tx = closes_tx.clone();
                tokio::spawn(async move {
                    let recorder = shared.clone();
                    let callback = move |request: &Request, response: Response| {
                        let header = |name: &str| {
                            request
                                .headers()
                                .get(name)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_string)
                        };
                        recorder.upgrades.lock().unwrap().push(Upgrade {
                            path: request.uri().path().to_string(),
                            authorization: header("authorization"),
                            user_agent: header("user-agent"),
                        });
                        Ok(response)
                    };
                    let Ok(socket) = tokio_tungstenite::accept_hdr_async(stream, callback).await
                    else {
                        return;
                    };
                    let (mut sink, mut source) = socket.split();
                    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
                    *shared.current.lock().unwrap() = Some(out_tx);
                    shared.connections.fetch_add(1, Ordering::SeqCst);

                    let record = |incoming: Option<Result<Message, _>>| -> bool {
                        match incoming {
                            Some(Ok(Message::Text(text))) => {
                                shared.received.lock().unwrap().push(text.to_string());
                                let _ = frames_tx.send(text.to_string());
                                true
                            }
                            Some(Ok(Message::Pong(_))) => {
                                let _ = pongs_tx.send(());
                                true
                            }
                            Some(Ok(Message::Close(frame))) => {
                                let close = match frame {
                                    Some(frame) => ClientClose {
                                        code: u16::from(frame.code),
                                        reason: frame.reason.to_string(),
                                    },
                                    None => ClientClose {
                                        code: 1005,
                                        reason: String::new(),
                                    },
                                };
                                let _ = closes_tx.send(close);
                                true
                            }
                            Some(Ok(_)) => true,
                            Some(Err(_)) | None => false,
                        }
                    };

                    loop {
                        // Reading comes first, so what the client already sent, a close above
                        // all, is recorded before a send to a socket it has since dropped fails.
                        tokio::select! {
                            biased;
                            incoming = source.next() => {
                                if !record(incoming) {
                                    return;
                                }
                            }
                            outgoing = out_rx.recv() => match outgoing {
                                Some(message) => {
                                    if sink.send(message).await.is_err() {
                                        // The client may have closed while this was being sent.
                                        let _ = tokio::time::timeout(Duration::from_secs(1), async {
                                            while record(source.next().await) {}
                                        })
                                        .await;
                                        return;
                                    }
                                }
                                None => return,
                            },
                        }
                    }
                });
            }
        });

        FakeLinkServer {
            addr,
            shared,
            frames: tokio::sync::Mutex::new(frames),
            pongs: tokio::sync::Mutex::new(pongs),
            closes: tokio::sync::Mutex::new(closes),
            task,
        }
    }

    /// The address an agent should be pointed at, which the link appends its path to.
    pub fn uri(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// How many WebSocket handshakes have completed.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// Waits until at least `count` handshakes have completed.
    pub async fn await_connections(&self, count: usize, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.connections() >= count {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.connections() >= count
    }

    /// Every upgrade request, in the order they arrived.
    pub fn upgrades(&self) -> Vec<Upgrade> {
        self.shared.upgrades.lock().unwrap().clone()
    }

    /// Every text frame any client has sent, in order.
    pub fn received(&self) -> Vec<String> {
        self.shared.received.lock().unwrap().clone()
    }

    /// The next text frame from the client, or `None` if none arrives in time.
    pub async fn await_frame(&self, timeout: Duration) -> Option<String> {
        let mut frames = self.frames.lock().await;
        tokio::time::timeout(timeout, frames.recv())
            .await
            .ok()
            .flatten()
    }

    /// Whether a pong arrives in time, which is what proves the client is still reading.
    pub async fn await_pong(&self, timeout: Duration) -> bool {
        let mut pongs = self.pongs.lock().await;
        matches!(
            tokio::time::timeout(timeout, pongs.recv()).await,
            Ok(Some(()))
        )
    }

    /// The next close frame the client sends, or `None` if none arrives in time.
    pub async fn await_close(&self, timeout: Duration) -> Option<ClientClose> {
        let mut closes = self.closes.lock().await;
        tokio::time::timeout(timeout, closes.recv())
            .await
            .ok()
            .flatten()
    }

    /// Sends one text frame to the most recent connection.
    pub fn send(&self, text: impl Into<String>) {
        self.push(Message::text(text.into()));
    }

    /// Sends a ping, which a conforming client answers without involving its handler.
    pub fn send_ping(&self) {
        self.push(Message::Ping(Vec::new().into()));
    }

    /// Sends a close frame carrying a code, such as 4003 for an unpair.
    pub fn close(&self, code: u16, reason: &str) {
        self.push(Message::Close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: reason.to_string().into(),
        })));
    }

    fn push(&self, message: Message) {
        let current = self.shared.current.lock().unwrap().clone();
        current
            .expect("no client is connected")
            .send(message)
            .expect("the connection has ended");
    }
}

impl Drop for FakeLinkServer {
    fn drop(&mut self) {
        self.task.abort();
        self.shared.current.lock().unwrap().take();
    }
}

/// A directory that is removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("fenpos-link-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An identity store paired to `server_url` with `token`, in a directory of its own.
pub fn paired_store(tag: &str, server_url: &str, token: &str) -> (TempDir, Arc<IdentityStore>) {
    let dir = TempDir::new(tag);
    let store = IdentityStore::open(dir.path()).unwrap();
    let paired_at: DateTime<Utc> = DateTime::parse_from_rfc3339("2026-09-03T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    store
        .save(&AgentIdentity {
            server_url: server_url.to_string(),
            agent_id: "agent-1".to_string(),
            agent_name: "test".to_string(),
            token: token.to_string(),
            paired_at,
        })
        .unwrap();
    (dir, Arc::new(store))
}

/// An identity store with nothing paired, in a directory of its own.
pub fn unpaired_store(tag: &str) -> (TempDir, Arc<IdentityStore>) {
    let dir = TempDir::new(tag);
    let store = IdentityStore::open(dir.path()).unwrap();
    (dir, Arc::new(store))
}
