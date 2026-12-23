//! Integration tests against an in-process mock Soloist (`accept_async` on
//! 127.0.0.1:0) and fake `soloist` shell scripts. Nothing here touches the
//! user's real daemon, data directory or network.
// Several helpers serve only the tests that run a fake daemon script,
// which exist on Unix alone.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use sp_core::{PlaybackStatus, PlayerCommand, PlayerEvent, RepeatMode, SoloistStatus};
use sp_soloist::{SoloistBackend, SoloistConfig, SoloistError};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/soloist/",
            $name
        ))
    };
}

const GET_QUEUE: &str = r#"{"type":"command","command":"get_queue","limit":0}"#;

/// A fresh, empty stand-in for Soloist's data directory.
fn temp_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Fast timings so the whole suite runs in well under a few seconds.
fn config(data_dir: &Path) -> SoloistConfig {
    SoloistConfig {
        data_dir: Some(data_dir.to_path_buf()),
        // Tests must opt in to spawning, and then only ever with a fake binary.
        spawn_if_missing: false,
        // Fake daemons must never outlive their test unless it says so.
        keep_daemon_running: false,
        // Fake binaries are scripts; never run them an extra time for --version.
        report_build_expiry: false,
        port_wait_timeout: Duration::from_millis(400),
        port_poll_interval: Duration::from_millis(10),
        probe_timeout: Duration::from_millis(300),
        connect_timeout: Duration::from_secs(2),
        backoff_initial: Duration::from_millis(10),
        backoff_max: Duration::from_millis(40),
        ..Default::default()
    }
}

/// An in-process stand-in for the daemon's WebSocket server.
///
/// Handshakes run concurrently, so a connection that never speaks (the
/// supervisor's TCP probe, or a socket whose close is delayed) can not hold
/// up the real client behind it.
struct MockDaemon {
    port: u16,
    sockets: mpsc::Receiver<WebSocketStream<TcpStream>>,
    acceptor: tokio::task::JoinHandle<()>,
}

impl MockDaemon {
    async fn bind() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, sockets) = mpsc::channel(8);
        let acceptor = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    // Bare TCP probes fail the handshake and are ignored.
                    if let Ok(ws) = tokio_tungstenite::accept_async(tcp).await {
                        let _ = tx.send(ws).await;
                    }
                });
            }
        });
        Self {
            port,
            sockets,
            acceptor,
        }
    }

    /// Advertises the mock in `dir` the way Soloist does.
    fn advertise(&self, dir: &Path) {
        std::fs::write(dir.join("ws.addr"), "127.0.0.1").unwrap();
        std::fs::write(dir.join("ws.port"), self.port.to_string()).unwrap();
    }

    /// The next real WebSocket client.
    async fn accept(&mut self) -> WebSocketStream<TcpStream> {
        tokio::time::timeout(WAIT, self.sockets.recv())
            .await
            .expect("no websocket client connected")
            .expect("mock acceptor stopped")
    }
}

impl Drop for MockDaemon {
    fn drop(&mut self) {
        self.acceptor.abort();
    }
}

async fn mock_daemon(dir: &Path) -> MockDaemon {
    let mock = MockDaemon::bind().await;
    mock.advertise(dir);
    mock
}

async fn next_text(ws: &mut WebSocketStream<TcpStream>) -> String {
    tokio::time::timeout(WAIT, async {
        loop {
            match ws
                .next()
                .await
                .expect("client hung up")
                .expect("websocket error")
            {
                Message::Text(text) => return text.as_str().to_string(),
                Message::Close(_) => panic!("client closed the socket"),
                _ => {}
            }
        }
    })
    .await
    .expect("no frame from the client")
}

/// Reports a logged-in session, as Soloist does right after a connection is
/// made, and expects the queue request that the client holds back until then.
async fn expect_queue_request(ws: &mut WebSocketStream<TcpStream>) {
    ws.send(Message::text(fixture!("auth_state.json")))
        .await
        .unwrap();
    assert_eq!(next_text(ws).await, GET_QUEUE);
}

async fn next_event(events: &mut mpsc::Receiver<PlayerEvent>) -> PlayerEvent {
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("no event in time")
        .expect("event stream ended")
}

/// Skips events until `wanted` matches.
async fn wait_for(
    events: &mut mpsc::Receiver<PlayerEvent>,
    wanted: impl Fn(&PlayerEvent) -> bool,
) -> PlayerEvent {
    loop {
        let event = next_event(events).await;
        if wanted(&event) {
            return event;
        }
    }
}

async fn finished(backend_task: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(WAIT, backend_task)
        .await
        .expect("supervisor did not stop")
        .unwrap();
}

#[cfg(unix)]
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn line_count(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[tokio::test]
async fn attaches_to_a_running_daemon_and_bridges_both_directions() {
    let dir = temp_dir("attach");
    let mut daemon = mock_daemon(&dir).await;
    let (raw_tx, mut raw_rx) = mpsc::channel(32);
    let mut config = config(&dir);
    config.raw_frames = Some(raw_tx);
    // Even with spawning enabled, a discovered daemon must win: this "binary"
    // would leave a marker behind if it were ever launched.
    #[cfg(unix)]
    {
        let marker = dir.join("spawned");
        config.binary = Some(script(
            &dir,
            "soloist",
            &format!("echo x >> '{}'\nexit 1", marker.display()),
        ));
        config.spawn_if_missing = true;
    }

    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);

    let mut ws = daemon.accept().await;
    // The client says nothing until Soloist reports a logged-in session:
    // a daemon that is still restoring its login rejects commands.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), ws.next())
            .await
            .is_err(),
        "the client sent a frame before the login was reported"
    );
    // What Soloist pushes on connect.
    ws.send(Message::text(fixture!("auth_state.json")))
        .await
        .unwrap();
    ws.send(Message::text(fixture!("playback_state.json")))
        .await
        .unwrap();
    // Now the client asks for the whole queue.
    assert_eq!(next_text(&mut ws).await, GET_QUEUE);

    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connected)
    );
    match next_event(&mut events).await {
        PlayerEvent::Device(device) => {
            assert!(device.logged_in);
            assert_eq!(device.device_name, "spotify-rust");
        }
        other => panic!("expected Device, got {other:?}"),
    }
    match next_event(&mut events).await {
        PlayerEvent::PlaybackSnapshot(playback) => {
            assert_eq!(playback.status, PlaybackStatus::Playing);
            assert_eq!(
                playback.track.as_ref().unwrap().name.as_deref(),
                Some("Hungry Cheetah")
            );
            assert_eq!(playback.volume, Some(40));
        }
        other => panic!("expected PlaybackSnapshot, got {other:?}"),
    }

    // The raw tap sees the frames verbatim.
    assert_eq!(raw_rx.recv().await.unwrap(), fixture!("auth_state.json"));
    assert_eq!(
        raw_rx.recv().await.unwrap(),
        fixture!("playback_state.json")
    );

    // Repeat is translated into two frames, in ctl order.
    commands
        .send(PlayerCommand::SetRepeat {
            mode: RepeatMode::Track,
        })
        .await
        .unwrap();
    assert_eq!(
        next_text(&mut ws).await,
        r#"{"type":"command","command":"set_repeat_context","enabled":false}"#
    );
    assert_eq!(
        next_text(&mut ws).await,
        r#"{"type":"command","command":"set_repeat_track","enabled":true}"#
    );
    commands
        .send(PlayerCommand::SetRepeat {
            mode: RepeatMode::Context,
        })
        .await
        .unwrap();
    assert_eq!(
        next_text(&mut ws).await,
        r#"{"type":"command","command":"set_repeat_track","enabled":false}"#
    );
    assert_eq!(
        next_text(&mut ws).await,
        r#"{"type":"command","command":"set_repeat_context","enabled":true}"#
    );
    commands
        .send(PlayerCommand::Seek { position_ms: 1234 })
        .await
        .unwrap();
    assert_eq!(
        next_text(&mut ws).await,
        r#"{"type":"command","command":"seek","position_ms":1234}"#
    );

    // Garbage, binary and unknown frames are skipped without killing the stream.
    ws.send(Message::text("this is not json")).await.unwrap();
    ws.send(Message::binary(vec![0u8, 159, 146, 150]))
        .await
        .unwrap();
    ws.send(Message::text(r#"{"type":"brand_new_event","x":1}"#))
        .await
        .unwrap();
    ws.send(Message::text(
        r#"{"type":"context_changed","whatever":true}"#,
    ))
    .await
    .unwrap();
    ws.send(Message::text(fixture!("error.json")))
        .await
        .unwrap();
    ws.send(Message::text(fixture!("volume_changed.json")))
        .await
        .unwrap();
    assert_eq!(next_event(&mut events).await, PlayerEvent::StateInvalidated);
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Error {
            message: "unknown command: bogus_cmd".into()
        }
    );
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::VolumeChanged { volume: 44 }
    );
    assert_eq!(raw_rx.recv().await.unwrap(), "this is not json");

    // Dropping the last command sender shuts the supervisor down cleanly...
    drop(commands);
    finished(task).await;
    // ...with a proper close handshake towards the daemon...
    let farewell = tokio::time::timeout(WAIT, ws.next()).await.unwrap();
    assert!(
        matches!(farewell, Some(Ok(Message::Close(_))) | None),
        "unexpected farewell: {farewell:?}"
    );
    // ...and the event stream ends.
    assert_eq!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        None
    );
    // The daemon was attached to, never spawned.
    assert!(!dir.join("spawned").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn reconnects_with_backoff_after_the_socket_closes() {
    let dir = temp_dir("reconnect");
    let mut daemon = mock_daemon(&dir).await;
    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config(&dir));

    let mut first = daemon.accept().await;
    expect_queue_request(&mut first).await;
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connected)
    );
    assert!(matches!(
        next_event(&mut events).await,
        PlayerEvent::Device(_)
    ));

    // The daemon goes away mid-session.
    first.close(None).await.unwrap();
    drop(first);
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Reconnecting { attempt: 1 })
    );

    // It is still advertised, so the supervisor re-attaches and re-syncs the queue.
    let mut second = daemon.accept().await;
    expect_queue_request(&mut second).await;
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connected)
    );
    assert!(matches!(
        next_event(&mut events).await,
        PlayerEvent::Device(_)
    ));
    second
        .send(Message::text(fixture!("position_sync.json")))
        .await
        .unwrap();
    assert!(
        matches!(next_event(&mut events).await, PlayerEvent::PositionSync(anchor) if anchor.position_ms == 105_921)
    );

    // An abrupt TCP drop (no close frame) is handled the same way, and the
    // attempt counter restarted after the successful connection.
    // (shutdown() rather than a bare drop, so the FIN does not depend on no
    // concurrently spawned test process having inherited the descriptor.)
    tokio::io::AsyncWriteExt::shutdown(second.get_mut())
        .await
        .unwrap();
    drop(second);
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Reconnecting { attempt: 1 })
    );
    let mut third = daemon.accept().await;
    expect_queue_request(&mut third).await;
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connected)
    );
    commands.send(PlayerCommand::Pause).await.unwrap();
    assert_eq!(
        next_text(&mut third).await,
        r#"{"type":"command","command":"pause"}"#
    );

    // Dropping the event receiver also shuts everything down.
    drop(events);
    finished(task).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn keeps_retrying_without_a_daemon_and_rejects_commands_meanwhile() {
    let dir = temp_dir("absent");
    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config(&dir));
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Reconnecting { attempt: 1 })
    );

    // Commands are answered instead of piling up in the channel.
    commands.send(PlayerCommand::Pause).await.unwrap();
    let error = wait_for(&mut events, |event| {
        matches!(event, PlayerEvent::Error { .. })
    })
    .await;
    assert_eq!(
        error,
        PlayerEvent::Error {
            message: "soloist is not connected".into()
        }
    );

    // A daemon that shows up later is picked up.
    let mut daemon = mock_daemon(&dir).await;
    let mut ws = daemon.accept().await;
    expect_queue_request(&mut ws).await;
    wait_for(&mut events, |event| {
        *event == PlayerEvent::Status(SoloistStatus::Connected)
    })
    .await;

    drop(commands);
    finished(task).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn gives_up_after_max_reconnect_attempts() {
    let dir = temp_dir("max-attempts");
    let mut config = config(&dir);
    config.max_reconnect_attempts = Some(2);
    let SoloistBackend {
        commands: _commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    let mut seen = Vec::new();
    while let Some(event) = tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
        seen.push(event);
    }
    assert_eq!(
        seen,
        [
            PlayerEvent::Status(SoloistStatus::Connecting),
            PlayerEvent::Status(SoloistStatus::Reconnecting { attempt: 1 }),
            PlayerEvent::Status(SoloistStatus::Reconnecting { attempt: 2 }),
            PlayerEvent::Status(SoloistStatus::Failed {
                reason: "no running soloist daemon found".into()
            }),
        ]
    );
    finished(task).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn refuses_a_non_loopback_endpoint_without_dialing() {
    let dir = temp_dir("non-loopback");
    // A listener on all interfaces: a careless client could reach it via 0.0.0.0.
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    std::fs::write(dir.join("ws.addr"), "0.0.0.0\n").unwrap();
    std::fs::write(
        dir.join("ws.port"),
        listener.local_addr().unwrap().port().to_string(),
    )
    .unwrap();

    let SoloistBackend {
        commands: _commands,
        mut events,
        task,
    } = sp_soloist::spawn(config(&dir));
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    match next_event(&mut events).await {
        PlayerEvent::Status(SoloistStatus::Failed { reason }) => {
            assert!(reason.contains("non-loopback"), "{reason}");
            assert!(reason.contains("0.0.0.0"), "{reason}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        None
    );
    finished(task).await;
    // Not even a TCP probe reached the listener.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), listener.accept())
            .await
            .is_err()
    );

    // The low-level dialer enforces the same guard on its own.
    for addr in ["192.168.1.20:80", "0.0.0.0:80", "[::]:80", "10.1.2.3:1"] {
        let result = sp_soloist::client::connect(addr.parse().unwrap(), WAIT).await;
        assert!(
            matches!(result, Err(SoloistError::NonLoopback(_))),
            "{addr}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn missing_binary_is_terminal() {
    let dir = temp_dir("no-binary");
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.binary = Some(dir.join("does-not-exist"));
    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::BinaryNotFound)
    );
    assert_eq!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        None
    );
    finished(task).await;
    assert!(
        commands.send(PlayerCommand::Pause).await.is_err(),
        "the command channel closes with the supervisor"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn exit_code_10_means_expired_and_is_never_respawned() {
    let dir = temp_dir("expired");
    let runs = dir.join("runs");
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.binary = Some(script(
        &dir,
        "soloist",
        &format!("echo run >> '{}'\nexit 10", runs.display()),
    ));

    let SoloistBackend {
        commands: _commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    // (A transient spawn failure such as ETXTBSY may add Reconnecting events first.)
    wait_for(&mut events, |event| {
        *event == PlayerEvent::Status(SoloistStatus::BinaryExpired)
    })
    .await;
    // Terminal: the stream ends, the task stops...
    assert_eq!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        None
    );
    finished(task).await;
    // ...and nothing respawns the binary afterwards.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(line_count(&runs), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn other_exit_codes_respawn_with_backoff() {
    let dir = temp_dir("crashing");
    let runs = dir.join("runs");
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.max_reconnect_attempts = Some(2);
    // Generous: the first exec of a freshly written script can be slow (e.g.
    // macOS security assessment). The wait ends as soon as the child exits.
    config.port_wait_timeout = Duration::from_secs(8);
    config.binary = Some(script(
        &dir,
        "soloist",
        &format!("echo run >> '{}'\nexit 1", runs.display()),
    ));

    let SoloistBackend {
        commands: _commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    let mut seen = Vec::new();
    while let Some(event) = tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
        seen.push(event);
    }
    finished(task).await;
    assert_eq!(seen[0], PlayerEvent::Status(SoloistStatus::Connecting));
    assert_eq!(
        seen[1..3],
        [1, 2].map(|attempt| PlayerEvent::Status(SoloistStatus::Reconnecting { attempt }))
    );
    assert!(
        matches!(&seen[3], PlayerEvent::Status(SoloistStatus::Failed { reason }) if reason.contains("exit")),
        "{:?}",
        seen[3]
    );
    assert_eq!(seen.len(), 4);
    assert!(!seen.contains(&PlayerEvent::Status(SoloistStatus::BinaryExpired)));
    // Initial try + 2 retries, minus any transient spawn failure (ETXTBSY).
    let runs = line_count(&runs);
    assert!(
        (2..=3).contains(&runs),
        "expected the daemon to be respawned, saw {runs} run(s): {seen:?}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn spawns_the_daemon_waits_for_its_port_and_kills_it_on_shutdown() {
    let dir = temp_dir("spawn");
    // The "daemon": records its pid and argv, advertises the test's mock
    // listener after a short delay (so the port poll is exercised), then idles.
    let mut daemon = MockDaemon::bind().await;
    let port = daemon.port;
    let d = dir.display();
    let body = format!(
        "echo $$ > '{d}/pid'\nfor a in \"$@\"; do echo \"$a\" >> '{d}/args'; done\nsleep 0.1\n\
         echo 127.0.0.1 > '{d}/ws.addr'\necho {port} > '{d}/ws.port'\nexec sleep 30"
    );
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.device_name = "test device".into();
    config.port_wait_timeout = Duration::from_secs(5);
    config.binary = Some(script(&dir, "soloist", &body));

    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    let mut ws = daemon.accept().await;
    expect_queue_request(&mut ws).await;
    assert_eq!(
        next_event(&mut events).await,
        PlayerEvent::Status(SoloistStatus::Connecting)
    );
    wait_for(&mut events, |event| {
        *event == PlayerEvent::Status(SoloistStatus::Connected)
    })
    .await;

    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "--device-name",
            "test device",
            "--ws",
            "127.0.0.1:0",
            "--integrator-name",
            "spotify-rust",
            "--data-dir",
            dir.to_str().unwrap()
        ]
    );
    let pid = std::fs::read_to_string(dir.join("pid"))
        .unwrap()
        .trim()
        .to_string();
    let alive = |pid: &str| {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(&pid), "the fake daemon should be running");

    drop(commands);
    finished(task).await;
    assert!(
        !alive(&pid),
        "a daemon we spawned must be killed on shutdown"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn expiry_during_a_session_is_terminal() {
    let dir = temp_dir("expire-later");
    let mut daemon = MockDaemon::bind().await;
    let port = daemon.port;
    let d = dir.display();
    // Advertises the mock, then "expires" once the test creates the trigger file.
    let body = format!(
        "echo 127.0.0.1 > '{d}/ws.addr'\necho {port} > '{d}/ws.port'\n\
         while [ ! -e '{d}/expire' ]; do sleep 0.02; done\nexit 10"
    );
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.port_wait_timeout = Duration::from_secs(5);
    config.binary = Some(script(&dir, "soloist", &body));

    let SoloistBackend {
        commands: _commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    let mut ws = daemon.accept().await;
    expect_queue_request(&mut ws).await;
    wait_for(&mut events, |event| {
        *event == PlayerEvent::Status(SoloistStatus::Connected)
    })
    .await;

    std::fs::write(dir.join("expire"), "").unwrap();
    wait_for(&mut events, |event| {
        *event == PlayerEvent::Status(SoloistStatus::BinaryExpired)
    })
    .await;
    assert_eq!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        None
    );
    finished(task).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_kept_daemon_survives_shutdown_logs_to_a_file_and_can_be_stopped() {
    let dir = temp_dir("keep");
    let mut daemon = MockDaemon::bind().await;
    let port = daemon.port;
    let d = dir.display();
    // Like the real daemon: writes soloist.pid, exits on SIGTERM.
    let body = format!(
        "echo $$ > '{d}/soloist.pid'
echo 'fake daemon up'
trap 'exit 0' TERM
         echo 127.0.0.1 > '{d}/ws.addr'
echo {port} > '{d}/ws.port'
         while :; do sleep 0.05; done"
    );
    let log = dir.join("logs").join("soloist.log");
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.keep_daemon_running = true;
    config.log_file = Some(log.clone());
    config.port_wait_timeout = Duration::from_secs(5);
    config.binary = Some(script(&dir, "soloist", &body));

    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    let mut ws = daemon.accept().await;
    expect_queue_request(&mut ws).await;
    wait_for(&mut events, |event| {
        *event == PlayerEvent::Status(SoloistStatus::Connected)
    })
    .await;

    let pid = sp_soloist::read_pid(&dir).await.unwrap().unwrap();
    drop(commands);
    finished(task).await;

    let alive = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(alive, "a kept daemon must outlive the backend");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().trim(),
        "fake daemon up"
    );

    assert_eq!(
        sp_soloist::stop_daemon(&dir, Duration::from_secs(5))
            .await
            .unwrap(),
        sp_soloist::StopOutcome::Stopped { pid }
    );
    // The pid file is stale now; a second stop finds nothing to do.
    assert_eq!(
        sp_soloist::stop_daemon(&dir, Duration::from_secs(5))
            .await
            .unwrap(),
        sp_soloist::StopOutcome::NotRunning
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn stopping_without_a_pid_file_is_a_no_op() {
    let dir = temp_dir("nopid");
    assert_eq!(
        sp_soloist::stop_daemon(&dir, Duration::from_secs(1))
            .await
            .unwrap(),
        sp_soloist::StopOutcome::NotRunning
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn reports_build_expiry_restores_the_saved_volume_and_saves_changes() {
    let dir = temp_dir("volume");
    let mut daemon = MockDaemon::bind().await;
    let port = daemon.port;
    let d = dir.display();
    let body = format!(
        "if [ \"$1\" = --version ]; then\n  echo 'soloist 9.9 build 1797897691 (20261222) (gabc) (test/none)'\n  exit 0\nfi\n\
         for a in \"$@\"; do echo \"$a\" >> '{d}/args'; done\n\
         echo 127.0.0.1 > '{d}/ws.addr'\necho {port} > '{d}/ws.port'\nexec sleep 30"
    );
    let volume_file = dir.join("state").join("volume");
    std::fs::create_dir_all(volume_file.parent().unwrap()).unwrap();
    std::fs::write(
        &volume_file,
        "73
",
    )
    .unwrap();
    let mut config = config(&dir);
    config.spawn_if_missing = true;
    config.report_build_expiry = true;
    config.volume_file = Some(volume_file.clone());
    config.port_wait_timeout = Duration::from_secs(5);
    config.binary = Some(script(&dir, "soloist", &body));

    let SoloistBackend {
        commands,
        mut events,
        task,
    } = sp_soloist::spawn(config);
    let mut ws = daemon.accept().await;
    expect_queue_request(&mut ws).await;

    // Build expiry (build time + 90 days) and the volume event both arrive.
    ws.send(Message::text(r#"{"type":"volume_changed","volume":55}"#))
        .await
        .unwrap();
    let (mut expiry, mut volume) = (None, None);
    while expiry.is_none() || volume.is_none() {
        match next_event(&mut events).await {
            PlayerEvent::BuildExpiry { expires_at_ms } => expiry = Some(expires_at_ms),
            PlayerEvent::VolumeChanged { volume: v } => volume = Some(v),
            _ => {}
        }
    }
    assert_eq!(expiry, Some((1_797_897_691 + 90 * 86_400) * 1000));
    assert_eq!(volume, Some(55));

    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(&args[args.len() - 2..], ["--initial-volume", "73"]);

    // Shutdown flushes the newest volume.
    drop(commands);
    finished(task).await;
    assert_eq!(std::fs::read_to_string(&volume_file).unwrap(), "55");
    std::fs::remove_dir_all(&dir).unwrap();
}
