//! WebSocket connection to Soloist with independent reader and writer tasks.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use sp_core::PlayerEvent;
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::discovery::ensure_loopback_addr;
use crate::error::SoloistError;
use crate::protocol::{decode_frame, truncate_for_log};

/// A plain (non-TLS) loopback WebSocket to Soloist.
pub type WsStream = WebSocketStream<TcpStream>;

/// Frames queued for the writer task.
const OUTBOUND_BUFFER: usize = 64;
/// How long a graceful close may take before the tasks are simply aborted.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);

/// Dials Soloist's WebSocket at `addr`.
///
/// The loopback guard runs first: for anything other than `127.0.0.1` / `::1`
/// this fails with [`SoloistError::NonLoopback`] without opening a socket. The
/// TCP connection is made to exactly `addr` (no name resolution).
pub async fn connect(addr: SocketAddr, timeout: Duration) -> Result<WsStream, SoloistError> {
    let addr = ensure_loopback_addr(addr)?;
    let handshake = async {
        let tcp = TcpStream::connect(addr)
            .await
            .map_err(|source| SoloistError::Connect { addr, source })?;
        if let Err(error) = tcp.set_nodelay(true) {
            debug!(%error, "could not set TCP_NODELAY on the soloist socket");
        }
        let (ws, _response) = tokio_tungstenite::client_async(format!("ws://{addr}/"), tcp).await?;
        Ok::<_, SoloistError>(ws)
    };
    tokio::time::timeout(timeout, handshake)
        .await
        .map_err(|_| SoloistError::Timeout("connecting to the soloist websocket"))?
}

/// Why the reader task stopped.
enum ReadEnd {
    /// The socket closed or failed.
    Closed(String),
    /// The consumer dropped the event receiver.
    ReceiverGone,
}

/// A live connection: a reader task turning frames into [`PlayerEvent`]s and a
/// writer task draining a queue of outbound text frames. Dropping the session
/// aborts both tasks.
pub(crate) struct Session {
    /// `None` once a graceful shutdown has started.
    outbound: Option<mpsc::Sender<String>>,
    reader: JoinHandle<ReadEnd>,
    writer: JoinHandle<Option<String>>,
    /// Signalled each time Soloist reports a logged-in session. Almost every
    /// command is rejected before that.
    logged_in: Arc<Notify>,
}

impl Session {
    pub(crate) fn start(
        ws: WsStream,
        events: mpsc::Sender<PlayerEvent>,
        raw_frames: Option<mpsc::Sender<String>>,
        volume: Arc<AtomicU8>,
    ) -> Self {
        let (sink, stream) = ws.split();
        let (outbound, outbound_rx) = mpsc::channel(OUTBOUND_BUFFER);
        let logged_in = Arc::new(Notify::new());
        Self {
            outbound: Some(outbound),
            reader: tokio::spawn(read_loop(
                stream,
                events,
                raw_frames,
                volume,
                Arc::clone(&logged_in),
            )),
            logged_in,
            writer: tokio::spawn(write_loop(sink, outbound_rx)),
        }
    }

    /// Notified each time Soloist reports a logged-in session; a report that
    /// arrived before anyone waited is kept.
    pub(crate) fn login_signal(&self) -> Arc<Notify> {
        Arc::clone(&self.logged_in)
    }

    /// Queues one text frame. `false` once the writer task is gone.
    pub(crate) async fn send(&self, frame: String) -> bool {
        match &self.outbound {
            Some(outbound) => outbound.send(frame).await.is_ok(),
            None => false,
        }
    }

    /// Resolves with a human-readable reason when the connection is lost, or
    /// `None` when the reader stopped because the event receiver was dropped.
    ///
    /// Must not be polled again after it has resolved.
    pub(crate) async fn closed(&mut self) -> Option<String> {
        tokio::select! {
            read = &mut self.reader => match read {
                Ok(ReadEnd::Closed(reason)) => Some(reason),
                Ok(ReadEnd::ReceiverGone) => None,
                Err(error) => Some(format!("soloist reader task failed: {error}")),
            },
            write = &mut self.writer => match write {
                Ok(Some(reason)) => Some(reason),
                Ok(None) => Some("soloist writer stopped".to_string()),
                Err(error) => Some(format!("soloist writer task failed: {error}")),
            },
        }
    }

    /// Sends a WebSocket close frame (best effort, bounded) and stops both tasks.
    pub(crate) async fn shutdown(mut self) {
        // Closing the queue makes the writer flush and send a close frame.
        self.outbound = None;
        if tokio::time::timeout(CLOSE_TIMEOUT, &mut self.writer)
            .await
            .is_err()
        {
            debug!("soloist writer did not close in time");
        }
        // `Drop` aborts whatever is still running.
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

async fn read_loop(
    mut stream: SplitStream<WsStream>,
    events: mpsc::Sender<PlayerEvent>,
    raw_frames: Option<mpsc::Sender<String>>,
    volume: Arc<AtomicU8>,
    logged_in: Arc<Notify>,
) -> ReadEnd {
    let mut raw_frames = raw_frames;
    while let Some(message) = stream.next().await {
        let text = match message {
            Ok(Message::Text(text)) => text,
            Ok(Message::Close(_)) => {
                return ReadEnd::Closed("soloist closed the websocket".to_string());
            }
            // Pings are answered by tungstenite; binary frames are not part of the protocol.
            Ok(_) => continue,
            Err(error) => return ReadEnd::Closed(format!("websocket read failed: {error}")),
        };
        let text = text.as_str();
        if let Some(tap) = &raw_frames {
            match tap.try_send(text.to_string()) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // A slow debug consumer must never stall playback events.
                    warn!("raw frame tap is full; dropping a frame");
                }
                Err(mpsc::error::TrySendError::Closed(_)) => raw_frames = None,
            }
        }
        match decode_frame(text) {
            Ok(decoded) => {
                for event in decoded {
                    let seen = match &event {
                        PlayerEvent::VolumeChanged { volume } => Some(*volume),
                        PlayerEvent::PlaybackSnapshot(playback) => playback.volume,
                        _ => None,
                    };
                    if matches!(&event, PlayerEvent::Device(device) if device.logged_in) {
                        logged_in.notify_one();
                    }
                    if let Some(seen) = seen.filter(|v| *v <= 100) {
                        volume.store(seen, Ordering::Relaxed);
                    }
                    if events.send(event).await.is_err() {
                        return ReadEnd::ReceiverGone;
                    }
                }
            }
            Err(error) => {
                warn!(%error, frame = %truncate_for_log(text), "skipping unparseable soloist frame")
            }
        }
    }
    ReadEnd::Closed("soloist websocket stream ended".to_string())
}

/// Returns `Some(reason)` on a write failure, `None` after a clean close.
async fn write_loop(
    mut sink: SplitSink<WsStream, Message>,
    mut outbound: mpsc::Receiver<String>,
) -> Option<String> {
    while let Some(frame) = outbound.recv().await {
        if let Err(error) = sink.send(Message::text(frame)).await {
            return Some(format!("websocket write failed: {error}"));
        }
    }
    if let Err(error) = sink.close().await {
        debug!(%error, "closing the soloist websocket failed");
    }
    None
}
