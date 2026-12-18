//! The agent's outbound connection to the server.
//!
//! The agent dials and the server never dials in. That is what makes the design work behind shop
//! NAT, and it has a security consequence worth stating: the agent opens no listening socket at
//! all, so there is no port to scan and nothing on the shop LAN can reach into it.
//!
//! The connection is expected to drop. A shop's internet goes out, a server restarts, a router
//! reboots overnight. None of those are faults to report and stop on, so this reconnects
//! indefinitely with [`Backoff`]. The one exception is close code 4003, which means the server no
//! longer knows this agent's credential.
//!
//! Every attempt is reported. Each failure names the attempt and the reason, each wait names how
//! long it is, and each frame that could not be sent says so. A log that thins itself out during
//! an outage is unreadable exactly when it is being read, because the reader cannot tell
//! throttling apart from an agent that stopped trying.
//!
//! Tasks. One task per started link owns the reconnect loop and its backoff. While connected, it
//! reads the socket and hands each parsed frame to the dispatcher's channel, and a second task
//! writes whatever [`FrameSender::send`] queued. The reader never stops reading the socket to wait
//! for the dispatcher: frames the channel cannot take yet wait in a bounded local queue, so pings
//! keep being answered however long one frame takes to act on. `send`, `start`, `stop` and
//! `state` take short locks and never wait on the network, so they are safe from any thread.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use rustls::ClientConfig;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, USER_AGENT};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};
use url::Url;

use super::FrameSender;
use super::agent_info::AgentInfo;
use super::backoff::Backoff;
use super::codec;
use super::frames::{AgentFrame, Hello, PROTOCOL_VERSION, ServerFrame};
use super::outbound::{self, MAX_OUTBOUND_BYTES, OutboundError, OutboundReceiver, OutboundSender};
use crate::logging;
use crate::net::tls::{self, UNTRUSTED_HINT};
use crate::store::IdentityStore;
use crate::store::identity::AgentIdentity;
use crate::util::server_url::{is_loopback_url, typed_host};
use crate::util::text::{is_blank, safe, trim_controls};
use crate::util::utf16;

/// Path the server accepts agent connections on.
const LINK_PATH: &str = "/api/agent-link";

/// How long to wait for the connection and the upgrade to complete.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a close handshake is given before the socket is abandoned.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long [`LinkClient::shutdown`] waits for the link's tasks, a little past the close timeout
/// so a close handshake that uses all of its time does not read as a hang.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(6);

/// The close code the server sends when an operator unpairs this agent.
///
/// The one close that must not be followed by a reconnect: the credential is gone on the server,
/// so every attempt would be refused, and the stored identity would keep the next boot from
/// reading a fresh pairing code.
pub const CLOSE_UNPAIRED: u16 = 4003;

/// Longest close reason kept, in UTF-8 bytes.
///
/// A close frame's payload is capped at 125 bytes by the WebSocket protocol and two of those are
/// the status code, so a reason can never legitimately carry more than this. It is enforced both
/// on the reasons this agent sends and on the ones it logs.
pub const MAX_CLOSE_REASON_BYTES: usize = 123;

/// Largest frame sent, in UTF-8 bytes. The server closes the link on a larger one, which would
/// take every printer offline for one oversized report.
pub const MAX_OUTBOUND_FRAME_BYTES: usize = 256 * 1024;

/// Most bytes held for a hello still being built. One largest frame short of the queue's limit,
/// so the hello, which goes into the queue ahead of them, always has room.
const HANDSHAKE_BUFFER_BYTES: usize = MAX_OUTBOUND_BYTES - MAX_OUTBOUND_FRAME_BYTES;

/// Longest `job.update` error message and `command.result` message sent, in UTF-16 units. The
/// server refuses a longer one outright, so it is cut to fit rather than lost.
pub const MAX_REPORTED_MESSAGE_UNITS: usize = 512;

/// Most raw frame text, in UTF-8 bytes, held between the socket and the dispatcher.
///
/// The socket is read continuously so pings are always answered, even while the dispatcher is
/// busy with one slow frame. What it has not taken yet waits here. Two maximum frames is far more
/// than any burst a working server sends, so reaching it means the server is outrunning this agent
/// without limit, and the link is closed rather than letting memory grow.
pub const MAX_PENDING_FRAME_BYTES: usize = 2 * codec::MAX_FRAME_BYTES;

/// Sent in the close frame when frames the dispatcher has not taken reach the pending limit.
const TOO_MANY_PENDING: &str = "too many unhandled frames";

/// Sent in the close frame when the agent shuts down.
const SHUTDOWN_REASON: &str = "agent shutting down";

/// Sent in the close frame when the server sends more than the frame cap.
const FRAME_TOO_LARGE: &str = "frame too large";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Reader = SplitStream<Socket>;
type Writer = SplitSink<Socket, Message>;
type StopSignal = watch::Receiver<Option<String>>;

/// What the link is doing, as reported by the `link` console command.
///
/// Observed state, never persisted. A socket cannot outlive the process that owns it, so a stored
/// "connected" would be wrong from the moment the agent restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkState {
    /// No credential, so there is nothing to connect to.
    Unpaired,
    /// Paired, but the link is not running.
    Idle,
    /// Dialling, or waiting out the backoff before the next attempt.
    Connecting,
    /// Connected and past the upgrade.
    Connected,
    /// Stopped deliberately. No further attempts are made until the link is started again.
    Stopped,
}

impl LinkState {
    /// The wording used in console output.
    pub fn label(self) -> &'static str {
        match self {
            LinkState::Unpaired => "not paired",
            LinkState::Idle => "idle",
            LinkState::Connecting => "connecting",
            LinkState::Connected => "connected",
            LinkState::Stopped => "stopped",
        }
    }
}

type UnpairedHandler = Arc<dyn Fn() + Send + Sync>;
type OutstandingSupplier = Arc<dyn Fn() -> Option<Vec<String>> + Send + Sync>;

struct Inner {
    state: LinkState,
    /// The credential the running link was started with, `None` when it is not running.
    identity: Option<AgentIdentity>,
    /// Which run of the reconnect loop is current. Starting and stopping both move it on, so a
    /// loop that is still winding down can tell it no longer speaks for the link.
    run: u64,
    /// The run the last start began. A loop whose run is this one has been superseded by stops
    /// alone, never by a newer start.
    started: u64,
    stop: Option<watch::Sender<Option<String>>>,
    task: Option<JoinHandle<()>>,
    /// Where frames go while a socket is open.
    outbound: Option<OutboundSender>,
    /// Frames sent while the hello is being built. The hello must be the first frame on the wire,
    /// so these wait for it and follow it, rather than being dropped for want of a queue.
    handshake: Option<HandshakeBuffer>,
}

/// Frames accepted ahead of the hello, in order, with the bytes they hold.
#[derive(Default)]
struct HandshakeBuffer {
    frames: Vec<String>,
    bytes: usize,
}

/// Holds the authenticated WebSocket to the server.
pub struct LinkClient {
    store: Arc<IdentityStore>,
    info: AgentInfo,
    frames: mpsc::Sender<ServerFrame>,
    runtime: Option<Handle>,
    /// Replaces the backoff's waits when set, so a test can run many attempts quickly.
    retry_delay: Option<Duration>,
    /// Most raw text, in bytes, of frames read but not yet taken by the dispatcher.
    pending_limit: usize,
    inner: Mutex<Inner>,
    /// Failed attempts since the last success, mirrored from the backoff the loop owns.
    attempts: AtomicU64,
    unpaired: Mutex<Option<UnpairedHandler>>,
    outstanding: Mutex<OutstandingSupplier>,
}

/// What woke the reader.
enum Event<'a> {
    /// The dispatcher's channel has room for the oldest waiting frame, or has closed.
    Room(Result<mpsc::Permit<'a, ServerFrame>, mpsc::error::SendError<()>>),
    /// The socket produced something, or ended.
    Read(Option<Result<Message, tungstenite::Error>>),
}

/// How one connection ended.
enum Ended {
    /// The link was stopped while connected.
    Stopped,
    /// The server closed with [`CLOSE_UNPAIRED`].
    Unpaired,
    /// Nothing is receiving frames any more.
    Orphaned,
    /// Anything else, with the reason. The loop reconnects.
    Lost(String),
}

impl LinkClient {
    /// A link that reads its credential from `store` each time it is started and hands every valid
    /// server frame to `frames`.
    ///
    /// Call it inside the agent's async runtime: the link's tasks are spawned there, whichever
    /// thread later calls [`start`](Self::start).
    pub fn new(
        store: Arc<IdentityStore>,
        info: AgentInfo,
        frames: mpsc::Sender<ServerFrame>,
    ) -> Arc<LinkClient> {
        LinkClient::build(store, info, frames, None, MAX_PENDING_FRAME_BYTES)
    }

    /// The same, waiting a fixed `delay` between attempts instead of backing off.
    #[doc(hidden)]
    pub fn with_retry_delay(
        store: Arc<IdentityStore>,
        info: AgentInfo,
        frames: mpsc::Sender<ServerFrame>,
        delay: Duration,
    ) -> Arc<LinkClient> {
        LinkClient::build(store, info, frames, Some(delay), MAX_PENDING_FRAME_BYTES)
    }

    /// The same, also holding at most `pending_bytes` of frames the dispatcher has not taken yet.
    #[doc(hidden)]
    pub fn with_pending_limit(
        store: Arc<IdentityStore>,
        info: AgentInfo,
        frames: mpsc::Sender<ServerFrame>,
        delay: Duration,
        pending_bytes: usize,
    ) -> Arc<LinkClient> {
        LinkClient::build(store, info, frames, Some(delay), pending_bytes)
    }

    fn build(
        store: Arc<IdentityStore>,
        info: AgentInfo,
        frames: mpsc::Sender<ServerFrame>,
        retry_delay: Option<Duration>,
        pending_limit: usize,
    ) -> Arc<LinkClient> {
        Arc::new(LinkClient {
            store,
            info,
            frames,
            runtime: Handle::try_current().ok(),
            retry_delay,
            pending_limit,
            inner: Mutex::new(Inner {
                state: LinkState::Idle,
                identity: None,
                run: 0,
                started: 0,
                stop: None,
                task: None,
                outbound: None,
                handshake: None,
            }),
            attempts: AtomicU64::new(0),
            unpaired: Mutex::new(None),
            outstanding: Mutex::new(Arc::new(|| None)),
        })
    }

    /// Starts connecting with the stored credential, and keeps reconnecting until
    /// [`stop`](Self::stop).
    ///
    /// A link that is already running is replaced, so one client never holds two connections.
    pub fn start(self: &Arc<Self>) {
        let Some(identity) = self.store.identity() else {
            logging::info("Not connecting: this agent is not paired");
            return;
        };
        let Some(runtime) = self.runtime.clone().or_else(|| Handle::try_current().ok()) else {
            logging::error("The link cannot start: no async runtime is running");
            return;
        };

        let (stop_tx, stop_rx) = watch::channel(None);
        let mut inner = self.lock();
        if let Some(previous) = inner.stop.take() {
            previous.send_replace(Some("link restarted".to_string()));
        }
        inner.run += 1;
        inner.started = inner.run;
        inner.state = LinkState::Connecting;
        inner.identity = Some(identity.clone());
        inner.outbound = None;
        drop_handshake(&mut inner, "the link restarted");
        inner.stop = Some(stop_tx);
        self.attempts.store(0, Ordering::Relaxed);
        let link = self.clone();
        let run = inner.run;
        inner.task = Some(runtime.spawn(async move {
            link.run(run, identity, stop_rx, Backoff::default()).await;
        }));
    }

    /// Stops connecting and closes the socket, if there is one, sending `reason` in the close
    /// frame for the server's log.
    ///
    /// Every frame [`send`](FrameSender::send) put in the socket's queue before this call is
    /// written, in the order it was accepted, before the close frame. Sending those frames and the
    /// close frame share one close timeout, so a server that stopped reading cannot hold the socket
    /// open, and what has not gone out by then is dropped. Frames held while a hello was being
    /// built never reach a socket: they are dropped here, and the log says how many. From this
    /// call on, `send` refuses frames.
    ///
    /// The client stays usable: [`start`](Self::start) after this connects again, which is what
    /// lets an unpair followed by a pair work in one session.
    pub fn stop(&self, reason: &str) {
        let mut inner = self.lock();
        // Signalled before the queue is dropped, so the writer learns why it is ending before it
        // sees the queue close, and sends the close frame instead of simply going quiet.
        if let Some(stop) = &inner.stop {
            stop.send_replace(Some(truncate_close_reason(reason).to_string()));
        }
        inner.run += 1;
        inner.state = LinkState::Stopped;
        inner.identity = None;
        inner.outbound = None;
        drop_handshake(&mut inner, "the link stopped");
    }

    /// Stops for good, as [`stop`](Self::stop) does, and waits for the link's tasks to finish.
    ///
    /// Frames accepted before the call are written ahead of the close frame within the close
    /// timeout, as for `stop`. The wait is bounded a little past that timeout, after which the
    /// tasks are abandoned.
    pub async fn shutdown(&self) {
        self.stop(SHUTDOWN_REASON);
        let task = self.lock().task.take();
        if let Some(mut task) = task
            && tokio::time::timeout(SHUTDOWN_WAIT, &mut task)
                .await
                .is_err()
        {
            logging::warn("The link retry thread did not stop within the close timeout");
            task.abort();
        }
    }

    /// What the link is currently doing.
    pub fn state(&self) -> LinkState {
        let inner = self.lock();
        if inner.identity.is_none() && inner.state != LinkState::Stopped {
            LinkState::Unpaired
        } else {
            inner.state
        }
    }

    /// The server the running link connects to, or `None` when it is not running.
    pub fn server_url(&self) -> Option<String> {
        self.lock()
            .identity
            .as_ref()
            .map(|identity| identity.server_url.clone())
    }

    /// How many connection attempts have failed since the last success.
    pub fn failed_attempts(&self) -> u64 {
        self.attempts.load(Ordering::Relaxed)
    }

    /// Registers what to do when the server unpairs this agent.
    ///
    /// The link itself only knows to stop. Forgetting the stored credential and the device set is
    /// the handler's decision, so the link leaves the store alone. Runs once per remote unpair,
    /// after the link has stopped reconnecting.
    pub fn on_unpaired(&self, handler: Box<dyn Fn() + Send + Sync>) {
        *lock(&self.unpaired) = Some(Arc::from(handler));
    }

    /// Registers where to find the jobs this agent has not finished reporting on.
    ///
    /// Read once per connection, as the `hello` is built. The link holds no job state of its own,
    /// which is why this is a supplier rather than a set kept here. `None` means it cannot say.
    pub fn outstanding_jobs(&self, supplier: Box<dyn Fn() -> Option<Vec<String>> + Send + Sync>) {
        *lock(&self.outstanding) = Arc::from(supplier);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// Updates the state, unless a newer start or a stop has taken the link over.
    fn set_state(&self, run: u64, state: LinkState) {
        let mut inner = self.lock();
        if inner.run == run {
            inner.state = state;
        }
    }

    /// Stops the link from inside the loop. Returns false when `run` was already superseded.
    fn halt(&self, run: u64) -> bool {
        halt_locked(&mut self.lock(), run)
    }

    // ---------------------------------------------------------------------
    // Connection lifecycle
    // ---------------------------------------------------------------------

    async fn run(
        self: Arc<Self>,
        run: u64,
        identity: AgentIdentity,
        mut stop: StopSignal,
        mut backoff: Backoff,
    ) {
        let endpoint = match endpoint_for(&identity.server_url) {
            Ok(endpoint) => endpoint,
            Err(reason) => {
                // The stored address came from a successful pairing, so this means the store was
                // edited by hand. Retrying cannot fix it, so this is the one failure that gives up.
                logging::error(&format!(
                    "The stored server address '{}' is not usable; run 'unpair' and pair again",
                    safe(&identity.server_url)
                ));
                logging::debug(&format!("The address was refused because {reason}"));
                self.set_state(run, LinkState::Idle);
                return;
            }
        };
        let shown = safe(&endpoint);
        let tls = tls::client_config().map(Arc::new);

        loop {
            if is_stopped(&stop) {
                return;
            }
            self.set_state(run, LinkState::Connecting);
            let attempt = backoff.attempts() + 1;
            logging::debug(&format!(
                "Connecting to {shown} (attempt {attempt} since the last success)"
            ));

            let connected = tokio::select! {
                biased;
                _ = stop.changed() => return,
                connected = connect(&endpoint, &identity.token, &self.info, &tls) => connected,
            };
            match connected {
                Err(reason) => logging::warn(&format!(
                    "Could not connect to {shown} (attempt {attempt} since the last success): {reason}"
                )),
                Ok(socket) => {
                    backoff.reset();
                    self.attempts.store(0, Ordering::Relaxed);
                    match self.session(run, socket, &shown, &mut stop).await {
                        Ended::Stopped => return,
                        Ended::Unpaired => {
                            self.unpaired_by_server(run);
                            return;
                        }
                        Ended::Orphaned => {
                            if self.halt(run) {
                                logging::warn(
                                    "Stopping the link: nothing is left to handle the server's frames",
                                );
                            }
                            return;
                        }
                        Ended::Lost(reason) => {
                            if !is_stopped(&stop) {
                                logging::warn(&format!("Link lost: {reason}"));
                            }
                        }
                    }
                }
            }

            if is_stopped(&stop) {
                logging::info("Not reconnecting: the link was stopped");
                return;
            }
            self.set_state(run, LinkState::Connecting);
            let backed_off = backoff.next_delay();
            self.attempts.store(backoff.attempts(), Ordering::Relaxed);
            let delay = self.retry_delay.unwrap_or(backed_off);
            // The delay grows to a minute, so it is worth a line of its own: otherwise an operator
            // watching the log go quiet cannot tell a long backoff from an agent that stopped.
            logging::info(&format!(
                "Next connection attempt in {}",
                describe_delay(delay)
            ));
            tokio::select! {
                biased;
                _ = stop.changed() => return,
                () = tokio::time::sleep(delay) => {}
            }
        }
    }

    /// Serves one open socket until it ends.
    async fn session(
        self: &Arc<Self>,
        run: u64,
        socket: Socket,
        shown: &str,
        stop: &mut StopSignal,
    ) -> Ended {
        let (sink, mut source) = socket.split();
        let (outbound, queue) = outbound::channel(MAX_OUTBOUND_BYTES);
        let (close_tx, close_rx) = oneshot::channel();
        let mut writer = tokio::spawn(write(sink, queue, stop.clone(), close_rx));

        // Opened before the hello is built, because building it reads the outstanding jobs and a
        // frame sent after that read is news the hello does not carry. With no buffer, `send`
        // would refuse that frame and the server would settle its job as lost.
        {
            let mut inner = self.lock();
            if inner.run == run {
                inner.handshake = Some(HandshakeBuffer::default());
            }
        }
        // Built before the lock is taken for good, because building it asks for the outstanding
        // jobs.
        let hello = self.encoded_hello();
        let installed = {
            let mut inner = self.lock();
            if inner.run == run {
                // The server reads the first frame as the handshake. The hello goes into the
                // fresh queue first, then whatever was sent while it was built, then the queue
                // is published, all under the lock `send` queues under, so nothing another
                // thread sends can reach the server ahead of it or out of order.
                let queued = hello.is_some_and(|hello| outbound.try_send(hello).is_ok());
                if let Some(buffered) = inner.handshake.take() {
                    for frame in buffered.frames {
                        if outbound.try_send(frame).is_err() {
                            logging::warn(
                                "Dropped a frame sent while the hello was being built: the queue refused it. The server settles this on the next handshake.",
                            );
                        }
                    }
                }
                inner.outbound = Some(outbound);
                inner.state = LinkState::Connected;
                Some(queued)
            } else {
                None
            }
        };
        if let Some(hello_queued) = installed {
            logging::info(&format!("Link established to {shown}"));
            if hello_queued {
                logging::debug("Sent hello");
            }
        }

        let ended = self.read(&mut source, stop, close_tx).await;

        {
            let mut inner = self.lock();
            if inner.run == run {
                inner.outbound = None;
                inner.handshake = None;
            }
        }
        // The writer finishes on its own once nothing can queue for it, after any close it was
        // asked to send. Bounded, because a peer that stopped reading can hold a write forever.
        if tokio::time::timeout(CLOSE_TIMEOUT, &mut writer)
            .await
            .is_err()
        {
            writer.abort();
        }
        ended
    }

    /// Reads frames off one socket.
    ///
    /// The socket is read at all times, so pings are answered however far behind the dispatcher
    /// is. Parsed frames the dispatcher's channel cannot take yet wait in `pending`, in the order
    /// they arrived, and move into the channel as it frees up. A stop drops whatever is still
    /// waiting.
    async fn read(
        &self,
        source: &mut Reader,
        stop: &mut StopSignal,
        close: oneshot::Sender<CloseFrame>,
    ) -> Ended {
        let mut close = Some(close);
        let mut pending: VecDeque<(ServerFrame, usize)> = VecDeque::new();
        let mut pending_bytes = 0usize;
        loop {
            let event = tokio::select! {
                biased;
                _ = stop.changed() => {
                    drain(source).await;
                    return Ended::Stopped;
                }
                permit = self.frames.reserve(), if !pending.is_empty() => Event::Room(permit),
                item = source.next() => Event::Read(item),
            };
            let item = match event {
                Event::Room(Ok(permit)) => {
                    if let Some((frame, size)) = pending.pop_front() {
                        pending_bytes -= size;
                        permit.send(frame);
                    }
                    continue;
                }
                Event::Room(Err(_)) => {
                    request_close(&mut close, SHUTDOWN_REASON);
                    drain(source).await;
                    return Ended::Orphaned;
                }
                Event::Read(item) => item,
            };
            match item {
                Some(Ok(Message::Text(text))) => {
                    let Some(frame) = parse(text.as_str()) else {
                        continue;
                    };
                    logging::debug(&format!(
                        "Received {} ({} chars)",
                        frame.type_name(),
                        utf16::len(text.as_str())
                    ));
                    let size = text.len();
                    if pending_bytes + size > self.pending_limit {
                        logging::error(&format!(
                            "The server sent more than {} bytes of frames the dispatcher has not taken yet. Closing the link.",
                            self.pending_limit
                        ));
                        request_close(&mut close, TOO_MANY_PENDING);
                        // Reading on until the server answers lets the socket close cleanly, so
                        // the server reads the close frame instead of a reset.
                        drain(source).await;
                        return Ended::Lost(format!(
                            "more than {} bytes of frames were waiting to be handled",
                            self.pending_limit
                        ));
                    }
                    pending_bytes += size;
                    pending.push_back((frame, size));
                }
                Some(Ok(Message::Close(frame))) => {
                    let (code, reason) = match &frame {
                        Some(frame) => (u16::from(frame.code), frame.reason.as_str()),
                        None => (1005, ""),
                    };
                    let mut described = format!("closed by the server ({code}");
                    if !is_blank(reason) {
                        described.push_str(": ");
                        described.push_str(&safe(truncate_close_reason(reason)));
                    }
                    described.push(')');
                    // Reading on lets the protocol layer send its answering close.
                    drain(source).await;
                    return if code == CLOSE_UNPAIRED {
                        Ended::Unpaired
                    } else {
                        Ended::Lost(described)
                    };
                }
                // Pings are answered by the protocol layer as the socket is read. Binary frames
                // are not part of this protocol and are ignored.
                Some(Ok(_)) => {}
                Some(Err(tungstenite::Error::Capacity(_))) => {
                    // A server streaming an unbounded message would exhaust this process's memory
                    // before any validation could run, so the cap is enforced as it is read.
                    logging::error(&format!(
                        "Server sent a frame larger than {} bytes; closing the link",
                        codec::MAX_FRAME_BYTES
                    ));
                    request_close(&mut close, FRAME_TOO_LARGE);
                    drain(source).await;
                    return Ended::Lost(format!(
                        "the server sent a frame larger than {} bytes",
                        codec::MAX_FRAME_BYTES
                    ));
                }
                Some(Err(e)) => return Ended::Lost(describe_failure(&e)),
                None => return Ended::Lost("the connection closed".to_string()),
            }
        }
    }

    /// Stops for good rather than reconnecting: the credential this link was using no longer
    /// exists on the server. What happens to the stored copy is the registered handler's business.
    ///
    /// A stop that arrived while the close was being finished does not change what the server
    /// said, so the handler still runs. Only a newer start, which now speaks for the link, means
    /// this run has nothing left to report.
    fn unpaired_by_server(&self, run: u64) {
        let report = {
            let mut inner = self.lock();
            halt_locked(&mut inner, run) || inner.started == run
        };
        if !report {
            return;
        }
        logging::warn(
            "The server unpaired this agent. The link will not reconnect until it is paired again.",
        );
        let handler = lock(&self.unpaired).clone();
        if let Some(handler) = handler
            && catch_unwind(AssertUnwindSafe(|| handler())).is_err()
        {
            logging::error("The unpair handler failed, which is a bug in this agent");
        }
    }

    /// The hello as it goes on the wire, or `None` when it is over the frame limit and would only
    /// make the server close the link.
    fn encoded_hello(&self) -> Option<String> {
        let json = codec::write(&AgentFrame::Hello(self.hello()));
        if json.len() > MAX_OUTBOUND_FRAME_BYTES {
            logging::warn(&format!(
                "Did not send hello: it is {} bytes, over the {MAX_OUTBOUND_FRAME_BYTES} byte limit the server accepts",
                json.len()
            ));
            return None;
        }
        Some(json)
    }

    fn hello(&self) -> Hello {
        let supplier = lock(&self.outstanding).clone();
        let outstanding = match catch_unwind(AssertUnwindSafe(|| supplier())) {
            // A partial list reads as "everything else has been abandoned" and would settle jobs
            // that are still printing, so a list over the server's cap is not sent at all.
            Ok(ids) => ids.filter(|ids| ids.len() <= codec::MAX_REPORTED_OUTSTANDING),
            Err(_) => {
                logging::error(
                    "Could not list the outstanding jobs for the handshake, which is a bug in this agent",
                );
                None
            }
        };
        Hello {
            protocol_version: PROTOCOL_VERSION,
            agent_version: self.info.agent_version.clone(),
            platform: self.info.platform.clone(),
            hostname: self.info.hostname.clone(),
            outstanding,
        }
    }
}

impl FrameSender for LinkClient {
    /// Queues a frame for the socket, if the link is up.
    ///
    /// Returns whether it was taken rather than failing, because the caller is usually a print
    /// worker reporting a job it has already printed. There is nothing useful for it to do about a
    /// closed socket, since the server settles what this agent no longer holds on the next
    /// handshake. A frame refused here is written to the local log, so an operator comparing the
    /// panel against the printer during an outage can see which updates never left the building.
    /// A frame held for a hello that never goes out is counted in the log when the link stops or
    /// restarts, not named one by one.
    fn send(&self, frame: AgentFrame) -> bool {
        let kind = frame.type_name();
        // Checked before the frame is serialised, so a down link costs nothing more than the line.
        if self.lock().is_down() {
            logging::warn(&format!(
                "Dropped {kind}: the link is down. The server settles this on the next handshake."
            ));
            return false;
        }

        let json = codec::write(&fit(frame));
        if json.len() > MAX_OUTBOUND_FRAME_BYTES {
            logging::warn(&format!(
                "Did not send {kind}: it is {} bytes, over the {MAX_OUTBOUND_FRAME_BYTES} byte limit the server accepts",
                json.len()
            ));
            return false;
        }

        // Queued under the lock `stop` takes, so a frame is in the queue before a stop begins, and
        // goes out ahead of the close frame, or is refused because the queue is gone. While the
        // hello is being built it is held for the hello instead, and a stop before the hello goes
        // out drops it with the count logged.
        let queued = {
            let mut inner = self.lock();
            let Inner {
                outbound,
                handshake,
                ..
            } = &mut *inner;
            match (outbound, handshake) {
                (Some(outbound), _) => outbound.try_send(json),
                // The hello is still being built. The frame waits for it, under the queue's
                // limit less one largest frame, so the hello itself always fits ahead of them.
                (None, Some(buffer)) => {
                    if buffer.bytes + json.len() > HANDSHAKE_BUFFER_BYTES {
                        Err(OutboundError::Full)
                    } else {
                        buffer.bytes += json.len();
                        buffer.frames.push(json);
                        Ok(())
                    }
                }
                (None, None) => Err(OutboundError::Closed),
            }
        };
        match queued {
            Ok(()) => {
                logging::debug(&format!("Sent {kind}"));
                true
            }
            Err(OutboundError::Full) => {
                logging::warn(&format!(
                    "Could not send {kind}: the {MAX_OUTBOUND_BYTES} byte send queue has no room for it"
                ));
                false
            }
            Err(OutboundError::Closed) => {
                logging::warn(&format!(
                    "Dropped {kind}: the link is down. The server settles this on the next handshake."
                ));
                false
            }
        }
    }
}

impl Inner {
    /// Whether a frame has nowhere to go: no socket queue and no hello being built.
    fn is_down(&self) -> bool {
        self.outbound.is_none() && self.handshake.is_none()
    }
}

/// Stops the link for `run`, under a lock already held. Returns false when `run` was already
/// superseded.
fn halt_locked(inner: &mut Inner, run: u64) -> bool {
    if inner.run != run {
        return false;
    }
    inner.run += 1;
    inner.state = LinkState::Stopped;
    inner.identity = None;
    inner.outbound = None;
    drop_handshake(inner, "the link stopped");
    true
}

/// Clears the frames held for a hello that will never go out, saying how many were lost and why.
fn drop_handshake(inner: &mut Inner, why: &str) {
    let Some(buffer) = inner.handshake.take() else {
        return;
    };
    let count = buffer.frames.len();
    if count > 0 {
        logging::warn(&format!(
            "Dropped {count} frame(s) sent while the hello was being built: {why}."
        ));
    }
}

/// Written by hand so nothing about the credential can reach a log line.
impl fmt::Debug for LinkClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkClient")
            .field("state", &self.state())
            .field("server_url", &self.server_url())
            .finish_non_exhaustive()
    }
}

/// Builds the WebSocket endpoint from the stored server address.
///
/// The scheme is mapped rather than assumed, so an install paired over plain HTTP against loopback
/// connects over `ws` and one paired over HTTPS connects over `wss`. A query or fragment is
/// dropped, and the link path is appended to any base path.
///
/// The transport rule is checked again here, not only where the address was stored. The stored
/// value outlives the moment it was written, and this is where the consequence lands: the bearer
/// token goes out in a header on every attempt, and over plain HTTP to anything but loopback it is
/// readable by whoever is on the path. The rule is the one pairing applies, judged on the host as
/// typed.
pub fn endpoint_for(server_url: &str) -> Result<String, String> {
    let trimmed = trim_controls(server_url).trim_end_matches('/');
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the address contains spaces or control characters".to_string());
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("the address has no scheme".to_string());
    };
    let socket_scheme = match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => "wss",
        "http" | "ws" => "ws",
        other => return Err(format!("unsupported scheme '{}'", safe(other))),
    };
    let base = match Url::parse(trimmed) {
        Ok(base) if typed_host(trimmed).is_some() && base.host_str().is_some() => base,
        _ => return Err("the address has no usable host".to_string()),
    };
    if socket_scheme == "ws" && !is_loopback_url(trimmed) {
        return Err(
            "plain HTTP carries this agent's credential, so it is accepted only to loopback"
                .to_string(),
        );
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, after) = rest.split_at(authority_end);
    let path = after[..after.find(['?', '#']).unwrap_or(after.len())].trim_end_matches('/');
    let endpoint = format!("{socket_scheme}://{authority}{path}{LINK_PATH}");

    // Rebuilding the address cannot move the host, but the check above is only worth anything if
    // the connection goes exactly where it looked.
    match Url::parse(&endpoint) {
        Ok(parsed) if parsed.host_str() == base.host_str() && parsed.port() == base.port() => {
            Ok(endpoint)
        }
        _ => Err("the address has no usable host".to_string()),
    }
}

/// Truncates a close reason to at most [`MAX_CLOSE_REASON_BYTES`] of UTF-8, counting bytes rather
/// than characters so a reason packed with multi-byte characters cannot carry several times its
/// budget. The cut lands on a character boundary.
pub fn truncate_close_reason(reason: &str) -> &str {
    if reason.len() <= MAX_CLOSE_REASON_BYTES {
        return reason;
    }
    let mut end = MAX_CLOSE_REASON_BYTES;
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

/// Opens one connection: TCP, TLS for `wss`, then the upgrade carrying the credential.
async fn connect(
    endpoint: &str,
    token: &str,
    info: &AgentInfo,
    tls: &Result<Arc<ClientConfig>, String>,
) -> Result<Socket, String> {
    let tls = tls.as_ref().map_err(|reason| reason.clone())?.clone();
    let mut request = endpoint
        .into_client_request()
        .map_err(|e| describe_failure(&e))?;
    // The value is never quoted back: the header parser's own complaint is not used either, so the
    // credential cannot reach the log this failure is written to.
    let mut authorization = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
        "the stored credential contains characters that cannot be sent in an HTTP header. Run 'unpair' and pair again with a new code.".to_string()
    })?;
    authorization.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, authorization);
    let user_agent = HeaderValue::from_str(&info.user_agent())
        .unwrap_or_else(|_| HeaderValue::from_static("FenPOS-Agent"));
    request.headers_mut().insert(USER_AGENT, user_agent);

    let config = WebSocketConfig::default()
        .max_message_size(Some(codec::MAX_FRAME_BYTES))
        .max_frame_size(Some(codec::MAX_FRAME_BYTES));
    // The handshake treats any answer but 101 as a failure, so a redirect is never followed to a
    // host the operator did not name.
    let attempt = tokio_tungstenite::connect_async_tls_with_config(
        request,
        Some(config),
        true,
        Some(Connector::Rustls(tls)),
    );
    match tokio::time::timeout(CONNECT_TIMEOUT, attempt).await {
        Err(_) => Err("the server did not answer in time".to_string()),
        Ok(Err(e)) => Err(describe_failure(&e)),
        Ok(Ok((socket, _response))) => Ok(socket),
    }
}

/// Writes queued frames to one socket, and the close frame when the link stops.
///
/// On a stop, every frame already queued goes out first, in order, then the close frame, all
/// within one close timeout. The last job updates of a shutdown are queued moments before the stop,
/// and a server that never receives them settles those jobs as lost, which shows a receipt that
/// printed as failed.
async fn write(
    mut sink: Writer,
    mut queue: OutboundReceiver,
    mut stop: StopSignal,
    mut close: oneshot::Receiver<CloseFrame>,
) {
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => {
                let reason = stop.borrow().clone().unwrap_or_default();
                // `send` queues under the lock `stop` takes, so nothing joins the queue once the
                // stop is visible here, and emptying it with `try_recv` sends exactly what was
                // accepted.
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
                    while let Some(message) = queue.try_recv() {
                        if sink.send(message).await.is_err() {
                            return;
                        }
                    }
                    let _ = sink.send(Message::Close(Some(close_frame(&reason)))).await;
                })
                .await;
                return;
            }
            requested = &mut close => {
                // An error means the reader has finished, and so has the socket.
                if let Ok(frame) = requested {
                    send_close(&mut sink, frame).await;
                }
                return;
            }
            message = queue.recv() => match message {
                Some(message) => {
                    if sink.send(message).await.is_err() {
                        return;
                    }
                }
                None => {
                    let reason = stop.borrow().clone();
                    if let Some(reason) = reason {
                        send_close(&mut sink, close_frame(&reason)).await;
                    }
                    return;
                }
            },
        }
    }
}

async fn send_close(sink: &mut Writer, frame: CloseFrame) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, sink.send(Message::Close(Some(frame)))).await;
}

fn close_frame(reason: &str) -> CloseFrame {
    CloseFrame {
        code: CloseCode::Normal,
        reason: truncate_close_reason(reason).to_string().into(),
    }
}

fn request_close(close: &mut Option<oneshot::Sender<CloseFrame>>, reason: &str) {
    if let Some(close) = close.take() {
        let _ = close.send(close_frame(reason));
    }
}

/// Keeps reading until the peer finishes closing, so the answering close goes out, bounded by
/// the close timeout.
async fn drain(source: &mut Reader) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        while let Some(Ok(_)) = source.next().await {}
    })
    .await;
}

fn is_stopped(stop: &StopSignal) -> bool {
    stop.borrow().is_some()
}

/// Parses one frame, or explains why it could not be.
///
/// A frame this agent cannot parse is logged and dropped, never fatal. A newer server may send
/// frames this version has no need to understand, and closing the link over one would take a
/// working printer offline for a message that did not concern it. The refusal quotes what the
/// server sent, so it is escaped before it reaches the log.
fn parse(raw: &str) -> Option<ServerFrame> {
    match catch_unwind(|| codec::read(raw)) {
        Ok(Ok(frame)) => Some(frame),
        Ok(Err(refusal)) => {
            logging::warn(&format!(
                "Ignored a frame from the server: {}",
                safe(refusal.message())
            ));
            None
        }
        // The codec's contract is that every malformed frame is a refusal. Reaching here means
        // that contract was broken, which nothing else would ever mention.
        Err(_) => {
            logging::error("Could not parse a frame from the server, which is a bug in this agent");
            None
        }
    }
}

/// Cuts the messages the server caps, so a long one is shortened rather than refused.
fn fit(frame: AgentFrame) -> AgentFrame {
    match frame {
        AgentFrame::JobUpdate(mut update) => {
            if let Some(message) = &mut update.error_message {
                cut(message);
            }
            AgentFrame::JobUpdate(update)
        }
        AgentFrame::CommandResult(mut result) => {
            if let Some(message) = &mut result.message {
                cut(message);
            }
            AgentFrame::CommandResult(result)
        }
        other => other,
    }
}

fn cut(message: &mut String) {
    let keep = utf16::truncate(message, MAX_REPORTED_MESSAGE_UNITS).len();
    message.truncate(keep);
}

/// Turns a failed connection or a broken socket into one line someone can act on.
///
/// A refused upgrade names the status the server, or a proxy in front of it, answered with, which
/// is what tells a proxy returning 502 apart from a server refusing the token.
fn describe_failure(error: &tungstenite::Error) -> String {
    match error {
        tungstenite::Error::Http(response) => {
            format!("handshake refused with HTTP {}", response.status().as_u16())
        }
        tungstenite::Error::Io(io) => describe_io(io),
        other => other.to_string(),
    }
}

fn describe_io(error: &io::Error) -> String {
    if let Some(tls) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return format!("{tls}{UNTRUSTED_HINT}");
    }
    if error.kind() == io::ErrorKind::ConnectionRefused {
        return "the connection was refused; check the address and that the server is running"
            .to_string();
    }
    error.to_string()
}

/// Renders a retry delay the way someone reading a log would say it.
fn describe_delay(delay: Duration) -> String {
    let millis = delay.as_millis();
    if millis < 1000 {
        format!("{millis}ms")
    } else {
        format!("{}s", millis / 1000)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
