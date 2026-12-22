use sp_core::{
    AudioQualityTier, CoverSize, DeviceInfo, EntityKind, PlaybackStatus, PlayerCommand,
    PlayerEvent, PositionAnchor, RepeatMode,
};

use super::*;

macro_rules! fixture {
    ($name:literal) => {
        (
            $name,
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fixtures/soloist/",
                $name
            )),
        )
    };
}

/// Every file in `fixtures/soloist/`. `every_fixture_file_is_covered` fails
/// when a file is added there without being listed (and tested) here.
const FIXTURES: &[(&str, &str)] = &[
    fixture!("auth_state.json"),
    fixture!("command_result.json"),
    fixture!("error.json"),
    fixture!("playback_changed.json"),
    fixture!("playback_state.json"),
    fixture!("playback_state_lossless.json"),
    fixture!("playback_state_paused.json"),
    fixture!("playback_state_playing.json"),
    fixture!("position_sync.json"),
    fixture!("queue_changed.json"),
    fixture!("queue_changed_live.json"),
    fixture!("queue_changed_sparse.json"),
    fixture!("track_changed.json"),
    fixture!("volume_changed.json"),
];

const NOW: u64 = 42;

fn text(name: &str) -> &'static str {
    FIXTURES
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("fixture {name} not listed"))
        .1
}

fn events(name: &str) -> Vec<PlayerEvent> {
    InboundFrame::parse(text(name)).unwrap().into_events_at(NOW)
}

fn single(name: &str) -> PlayerEvent {
    let mut events = events(name);
    assert_eq!(events.len(), 1, "{name} should map to exactly one event");
    events.remove(0)
}

fn snapshot(name: &str) -> Playback {
    match single(name) {
        PlayerEvent::PlaybackSnapshot(playback) => *playback,
        other => panic!("{name}: expected a snapshot, got {other:?}"),
    }
}

fn queue(name: &str) -> Queue {
    match single(name) {
        PlayerEvent::QueueChanged(queue) => queue,
        other => panic!("{name}: expected a queue, got {other:?}"),
    }
}

#[test]
fn every_fixture_file_is_covered() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/soloist");
    let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    on_disk.sort();
    let mut listed: Vec<String> = FIXTURES.iter().map(|(name, _)| name.to_string()).collect();
    listed.sort();
    assert_eq!(
        on_disk, listed,
        "fixtures/soloist/ and the FIXTURES list are out of sync"
    );

    for (name, json) in FIXTURES {
        let frame = InboundFrame::parse(json).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_ne!(
            frame,
            InboundFrame::Unknown,
            "{name} has an unrecognised type"
        );
        assert!(
            !frame.into_events_at(NOW).is_empty(),
            "{name} produced no events"
        );
        // The public entry point agrees.
        assert!(!decode_frame(json).unwrap().is_empty(), "{name}");
    }
}

#[test]
fn auth_state() {
    assert_eq!(
        single("auth_state.json"),
        PlayerEvent::Device(DeviceInfo {
            logged_in: true,
            is_active: false,
            device_name: "spotify-rust".into()
        })
    );
}

#[test]
fn command_result() {
    assert_eq!(
        single("command_result.json"),
        PlayerEvent::CommandResult {
            command: "set_volume".into()
        }
    );
}

#[test]
fn error() {
    assert_eq!(
        single("error.json"),
        PlayerEvent::Error {
            message: "unknown command: bogus_cmd".into()
        }
    );
}

#[test]
fn playback_changed() {
    assert_eq!(
        single("playback_changed.json"),
        PlayerEvent::PlaybackChanged {
            status: PlaybackStatus::Buffering
        }
    );
}

#[test]
fn volume_changed() {
    assert_eq!(
        single("volume_changed.json"),
        PlayerEvent::VolumeChanged { volume: 44 }
    );
}

#[test]
fn position_sync() {
    assert_eq!(
        single("position_sync.json"),
        PlayerEvent::PositionSync(PositionAnchor {
            position_ms: 105_921,
            timestamp_ms: 1_797_955_626_427,
            speed: 1.0
        })
    );
}

#[test]
fn playback_state() {
    let playback = snapshot("playback_state.json");
    assert_eq!(playback.status, PlaybackStatus::Playing);
    let track = playback.track.as_ref().unwrap();
    assert_eq!(track.uri, "spotify:track:4TbGStaDDzQjtXR0qSNDK3");
    assert_eq!(track.kind, EntityKind::Track);
    assert_eq!(track.name.as_deref(), Some("Hungry Cheetah"));
    assert_eq!(track.artist_line(), "Thaman S, Ritesh G Rao");
    assert_eq!(
        track.artists[0].uri,
        "spotify:artist:2FgHPfRprDaylrSRVf1UlN"
    );
    let album = track.album.as_ref().unwrap();
    assert_eq!(album.uri, "spotify:album:6SFRkpNHO3HMqlYHEto5D9");
    assert_eq!(
        album.name.as_deref(),
        Some("They Call Him OG (Hindi) [Original Motion Picture Soundtrack]")
    );
    assert_eq!(track.duration_ms, Some(119_053));
    assert_eq!(
        track.covers.iter().map(|c| c.size).collect::<Vec<_>>(),
        [
            CoverSize::Small,
            CoverSize::Default,
            CoverSize::Large,
            CoverSize::XLarge
        ]
    );
    assert_eq!(
        track.cover(CoverSize::Small).unwrap().url,
        "https://i.scdn.co/image/ab67616d00004851f8811bb969704454d2a1cc68"
    );
    assert_eq!(
        playback.context_uri.as_deref(),
        Some("spotify:track:26fgK9xSG23LeMShACGzrj")
    );
    let quality = playback.audio_quality.unwrap();
    assert_eq!(
        (quality.tier, quality.source_bit_depth),
        (AudioQualityTier::High, None)
    );
    assert_eq!(
        playback.anchor,
        Some(PositionAnchor {
            position_ms: 69_583,
            timestamp_ms: 1_797_955_416_025,
            speed: 1.0
        })
    );
    assert_eq!(playback.volume, Some(40));
    assert_eq!(
        playback.options,
        PlaybackOptions {
            shuffle: false,
            repeat: RepeatMode::Off,
            playback_speed: 1.0
        }
    );
    let actions = playback.actions;
    assert!(
        actions.pause
            && actions.seek
            && actions.skip_next
            && actions.skip_prev
            && actions.add_to_queue
    );
    assert!(!actions.set_repeat && !actions.shuffle);
    assert_eq!(actions.seek_forward_step_ms, Some(15_000));
    assert_eq!(actions.seek_backward_step_ms, Some(15_000));
    // Interpolation works straight off the converted snapshot.
    assert_eq!(playback.position_ms(1_797_955_416_025 + 1_000), 70_583);
}

#[test]
fn playback_state_paused() {
    let playback = snapshot("playback_state_paused.json");
    assert_eq!(playback.status, PlaybackStatus::Paused);
    assert_eq!(
        playback.track.as_ref().unwrap().name.as_deref(),
        Some("Race Gurram")
    );
    assert_eq!(playback.track.as_ref().unwrap().artist_line(), "Usha Uthup");
    assert_eq!(playback.duration_ms(), Some(210_952));
    assert_eq!(
        playback.anchor,
        Some(PositionAnchor {
            position_ms: 184_826,
            timestamp_ms: 1_797_956_169_455,
            speed: 0.0
        })
    );
    assert_eq!(playback.volume, Some(50));
    // While paused Soloist offers "play" instead of "pause".
    assert!(!playback.actions.pause);
    assert!(playback.actions.seek);
    assert_eq!(playback.position_ms(u64::MAX), 184_826);
}

#[test]
fn playback_state_playing() {
    let playback = snapshot("playback_state_playing.json");
    assert_eq!(playback.status, PlaybackStatus::Playing);
    let track = playback.track.as_ref().unwrap();
    assert_eq!(track.uri, "spotify:track:3YDvQHje2pEmeBe9r7WWeX");
    assert_eq!(track.name.as_deref(), Some("Panjaa"));
    assert_eq!(
        track.artist_line(),
        "Yuvan Shankar Raja, Saraswati Putra Ramajogayya Sastry"
    );
    assert_eq!(
        track.album.as_ref().unwrap().uri,
        "spotify:album:1bfMQJuVRZlV7sExj9X09X"
    );
    assert_eq!(track.duration_ms, Some(214_742));
    assert_eq!(playback.anchor.unwrap().position_ms, 169_763);
    assert_eq!(playback.anchor.unwrap().speed, 1.0);
    assert!(playback.actions.pause);
}

#[test]
fn playback_state_lossless() {
    let playback = snapshot("playback_state_lossless.json");
    let quality = playback.audio_quality.unwrap();
    assert_eq!(quality.tier, AudioQualityTier::Lossless);
    assert_eq!(quality.source_bit_depth, Some(16));
    assert_eq!(quality.badge(), "Lossless 16-bit");
    let track = playback.track.as_ref().unwrap();
    assert_eq!(
        track.name.as_deref(),
        Some("Shivametthara Jangama - From \"Dada\"")
    );
    assert_eq!(track.artists.len(), 4);
    assert_eq!(
        track.artist_line(),
        "Thaman S, Kareemulla, Sri Krishna, Jangi Reddy"
    );
    assert_eq!(track.duration_ms, Some(244_059));
    assert_eq!(
        playback.context_uri.as_deref(),
        Some("spotify:album:5QxUhSTTwmQ6Tz649WAMcx")
    );
    assert_eq!(playback.options.repeat, RepeatMode::Context);
    assert!(!playback.options.shuffle);
    assert_eq!(playback.volume, Some(49));
    // This capture carries the two extra presence flags.
    assert!(playback.actions.set_repeat && playback.actions.shuffle && playback.actions.pause);
    assert_eq!(playback.anchor.unwrap().timestamp_ms, 1_797_970_482_122);
}

#[test]
fn track_changed() {
    let PlayerEvent::TrackChanged(track) = single("track_changed.json") else {
        panic!("expected TrackChanged");
    };
    assert_eq!(track.uri, "spotify:track:4io2ZCGuqKnr3MSnDPk5ES");
    assert_eq!(track.name.as_deref(), Some("Race Gurram"));
    assert_eq!(
        track.artist_line(),
        "Usha Uthup, Thaman S, Varikuppala Yadagiri"
    );
    assert_eq!(
        track.album.as_ref().unwrap().uri,
        "spotify:album:2iatIf3DsNyjb5FgNNzGSD"
    );
    assert_eq!(
        track.album.as_ref().unwrap().name.as_deref(),
        Some("Race Gurram")
    );
    assert_eq!(track.duration_ms, Some(210_952));
    assert_eq!(track.covers.len(), 4);
}

#[test]
fn queue_changed() {
    let queue = queue("queue_changed.json");
    assert_eq!((queue.previous.len(), queue.upcoming.len()), (1, 1));
    let previous = &queue.previous[0];
    assert!(previous.uid.starts_with("65643237"));
    assert_eq!(previous.source, "autoplay");
    assert_eq!(previous.track.uri, "spotify:track:3YDvQHje2pEmeBe9r7WWeX");
    assert_eq!(previous.track.name.as_deref(), Some("Panjaa"));
    assert_eq!(previous.track.duration_ms, Some(215_000));
    assert_eq!(previous.track.artist_line(), "Yuvan Shankar Raja");
    let upcoming = &queue.upcoming[0];
    assert_eq!(upcoming.track.uri, "spotify:track:0WFRytC2URiGkns4pakRsQ");
    assert_eq!(upcoming.track.name.as_deref(), Some("Jalsa Jalsa"));
    assert_eq!(
        upcoming.track.album.as_ref().unwrap().name.as_deref(),
        Some("Jalsa")
    );
    assert_eq!(upcoming.track.duration_ms, Some(258_000));
    assert_eq!(upcoming.track.covers.len(), 4);
}

#[test]
fn queue_changed_live() {
    let queue = queue("queue_changed_live.json");
    assert_eq!((queue.previous.len(), queue.upcoming.len()), (1, 1));
    for item in queue.previous.iter().chain(&queue.upcoming) {
        assert_eq!(item.uid, "7474fc16920f25a2ca95");
        assert_eq!(item.source, "context");
        assert_eq!(item.track.uri, "spotify:track:1Qpx9CyMKQ3knvh3lVpYjH");
        assert_eq!(item.track.artists.len(), 4);
        assert_eq!(item.track.duration_ms, Some(244_000));
    }
}

#[test]
fn queue_changed_sparse_items_have_no_metadata() {
    let queue = queue("queue_changed_sparse.json");
    assert_eq!((queue.previous.len(), queue.upcoming.len()), (2, 2));
    for item in queue.previous.iter().chain(&queue.upcoming) {
        assert_eq!(item.source, "context");
        assert_eq!(item.track.uri, "spotify:track:1Qpx9CyMKQ3knvh3lVpYjH");
        assert_eq!(item.track.kind, EntityKind::Track);
        assert_eq!(item.track.name, None);
        assert!(item.track.artists.is_empty() && item.track.covers.is_empty());
        assert_eq!(item.track.album, None);
        assert_eq!(item.track.duration_ms, None);
        assert_eq!(
            item.track.display_name(),
            "spotify:track:1Qpx9CyMKQ3knvh3lVpYjH"
        );
    }
}

#[test]
fn unknown_event_type_is_tolerated() {
    let json = r#"{"type":"jam_session_started","participants":[1,2,3]}"#;
    assert_eq!(InboundFrame::parse(json).unwrap(), InboundFrame::Unknown);
    assert_eq!(decode_frame(json).unwrap(), vec![]);
}

#[test]
fn garbage_frames_are_errors_not_panics() {
    for garbage in [
        "",
        "not json",
        "[1,2,3]",
        "42",
        "null",
        r#"{"no_type":true}"#,
        r#"{"type":7}"#,
        r#"{"type":"auth_state""#,
    ] {
        assert!(
            matches!(decode_frame(garbage), Err(SoloistError::Frame(_))),
            "{garbage:?}"
        );
    }
}

#[test]
fn unobserved_events_invalidate_state() {
    for json in [
        r#"{"type":"context_changed"}"#,
        r#"{"type":"device_changed","device":{"name":"Kitchen"}}"#,
        r#"{"type":"options_changed"}"#,
        r#"{"type":"options_changed","options":null}"#,
        r#"{"type":"options_changed","options":"shuffle"}"#,
        r#"{"type":"options_changed","options":{"something_else":1}}"#,
        r#"{"type":"options_changed","shuffle":true}"#,
    ] {
        assert_eq!(
            decode_frame(json).unwrap(),
            vec![PlayerEvent::StateInvalidated],
            "{json}"
        );
    }
}

#[test]
fn options_changed_with_options_object() {
    let json = r#"{"type":"options_changed","options":{"shuffle":true,"repeat":"track","playback_speed":1,"modes":{"context_enhancement":"NONE"}}}"#;
    assert_eq!(
        decode_frame(json).unwrap(),
        vec![
            PlayerEvent::OptionsChanged(PlaybackOptions {
                shuffle: true,
                repeat: RepeatMode::Track,
                playback_speed: 1.0
            }),
            PlayerEvent::StateInvalidated,
        ]
    );
    // Partial / odd payloads fall back to defaults for the rest.
    let partial = r#"{"type":"options_changed","options":{"repeat":"sideways","shuffle":true,"playback_speed":"fast"}}"#;
    assert_eq!(
        decode_frame(partial).unwrap()[0],
        PlayerEvent::OptionsChanged(PlaybackOptions {
            shuffle: true,
            repeat: RepeatMode::Off,
            playback_speed: 1.0
        })
    );
}

#[test]
fn missing_and_misshapen_fields_degrade_gracefully() {
    let at = |json: &str| InboundFrame::parse(json).unwrap().into_events_at(NOW);

    assert_eq!(
        at(r#"{"type":"auth_state"}"#),
        vec![PlayerEvent::Device(DeviceInfo::default())]
    );
    assert_eq!(
        at(r#"{"type":"auth_state","logged_in":"yes","device_name":17,"is_active":true}"#),
        vec![PlayerEvent::Device(DeviceInfo {
            logged_in: false,
            is_active: true,
            device_name: String::new()
        })]
    );

    // An empty snapshot is "nothing loaded".
    let empty = at(r#"{"type":"playback_state"}"#);
    assert_eq!(empty, vec![PlayerEvent::PlaybackSnapshot(Box::default())]);
    let nulls = at(
        r#"{"type":"playback_state","status":"rewinding","item":null,"context":null,"audio_quality":null,
            "position":null,"volume":null,"options":null,"available_actions":null}"#,
    );
    let PlayerEvent::PlaybackSnapshot(playback) = &nulls[0] else {
        panic!()
    };
    assert_eq!(playback.status, PlaybackStatus::Unknown);
    assert!(playback.track.is_none() && playback.anchor.is_none() && playback.volume.is_none());

    // Wrong shapes inside an otherwise good snapshot only lose that field.
    let odd = at(
        r#"{"type":"playback_state","status":"playing","volume":133.7,
            "item":{"uri":"spotify:episode:abc","decorations":{"identity":"nameless","creators":"nobody",
                    "visual_identity":{"cover":[{"url":"https://i.scdn.co/image/x","size":"gigantic"},{"size":"small"},7]},
                    "parent":{"entity":{"decorations":{"identity":{"name":"No Uri Show"}}}},
                    "playback":{"duration_ms":-5,"content_ratings":{"explicit":true}}}},
            "audio_quality":{"tier":"hi_res_9000","source_bit_depth":24},
            "position":{"position_ms":1500.4,"speed":"fast"},
            "context":"spotify:show:xyz",
            "options":[1,2],
            "available_actions":{"pause":{},"seek":null,"seek_forward":{"step_ms":"far"},"seek_backward":{"step_ms":5000}}}"#,
    );
    let PlayerEvent::PlaybackSnapshot(playback) = &odd[0] else {
        panic!()
    };
    let track = playback.track.as_ref().unwrap();
    assert_eq!(track.uri, "spotify:episode:abc");
    assert_eq!(
        track.kind,
        EntityKind::Episode,
        "kind falls back to the URI segment"
    );
    assert_eq!(track.name, None);
    assert!(track.artists.is_empty());
    assert_eq!(track.album, None, "a parent without a URI is dropped");
    assert_eq!(track.covers.len(), 1);
    assert_eq!(track.covers[0].size, CoverSize::Unknown);
    assert_eq!(track.duration_ms, None);
    let quality = playback.audio_quality.unwrap();
    assert_eq!(
        (quality.tier, quality.source_bit_depth),
        (AudioQualityTier::Unknown, Some(24))
    );
    // No timestamp: the supplied clock; unusable speed: 1 because the status is playing.
    assert_eq!(
        playback.anchor,
        Some(PositionAnchor {
            position_ms: 1_500,
            timestamp_ms: NOW,
            speed: 1.0
        })
    );
    assert_eq!(playback.volume, Some(100), "volume is clamped");
    assert_eq!(playback.context_uri, None);
    assert_eq!(playback.options, PlaybackOptions::default());
    assert!(playback.actions.pause && !playback.actions.seek);
    assert_eq!(playback.actions.seek_forward_step_ms, None);
    assert_eq!(playback.actions.seek_backward_step_ms, Some(5_000));

    // Events that cannot be described ask the core to re-sync; a position
    // without a position is simply dropped.
    assert_eq!(
        at(r#"{"type":"track_changed"}"#),
        vec![PlayerEvent::StateInvalidated]
    );
    assert_eq!(
        at(r#"{"type":"track_changed","item":{"entity_type":"track"}}"#),
        vec![PlayerEvent::StateInvalidated]
    );
    assert_eq!(
        at(r#"{"type":"playback_changed","status":5}"#),
        vec![PlayerEvent::StateInvalidated]
    );
    assert_eq!(
        at(r#"{"type":"playback_changed","status":"stalled"}"#),
        vec![PlayerEvent::PlaybackChanged {
            status: PlaybackStatus::Unknown
        }]
    );
    assert_eq!(
        at(r#"{"type":"volume_changed"}"#),
        vec![PlayerEvent::StateInvalidated]
    );
    assert_eq!(
        at(r#"{"type":"volume_changed","volume":-3}"#),
        vec![PlayerEvent::VolumeChanged { volume: 0 }]
    );
    assert_eq!(at(r#"{"type":"position_sync"}"#), vec![]);
    assert_eq!(
        at(r#"{"type":"position_sync","position":{"speed":1}}"#),
        vec![]
    );
    assert_eq!(
        at(r#"{"type":"command_result"}"#),
        vec![PlayerEvent::CommandResult {
            command: String::new()
        }]
    );
    assert!(
        matches!(&at(r#"{"type":"error"}"#)[0], PlayerEvent::Error { message } if !message.is_empty())
    );

    // Queue entries without a URI are skipped; the rest survive.
    let queue = at(r#"{"type":"queue_changed","previous":"none","upcoming":[
            {"uid":"a","source":"queue","item":{"uri":"spotify:track:one","entity_type":"track"}},
            {"uid":"b","item":{"entity_type":"track"}},
            "junk",
            {"item":{"uri":"spotify:track:two","entity_type":"podcast_chapter"}}]}"#);
    let PlayerEvent::QueueChanged(queue) = &queue[0] else {
        panic!()
    };
    assert!(queue.previous.is_empty());
    assert_eq!(queue.upcoming.len(), 2);
    assert_eq!(
        (
            queue.upcoming[0].uid.as_str(),
            queue.upcoming[0].source.as_str()
        ),
        ("a", "queue")
    );
    assert_eq!(queue.upcoming[1].uid, "");
    assert_eq!(
        queue.upcoming[1].track.kind,
        EntityKind::Track,
        "unknown entity_type falls back to the URI"
    );
}

#[test]
fn log_truncation_is_char_boundary_safe() {
    assert_eq!(truncate_for_log("short"), "short");
    let long = "é".repeat(500);
    let truncated = truncate_for_log(&long);
    assert_eq!(truncated.chars().count(), 201);
    assert!(truncated.ends_with('…'));
}

#[test]
fn outbound_frames_are_exact() {
    let uri = "spotify:track:4io2ZCGuqKnr3MSnDPk5ES".to_string();
    let cases: Vec<(PlayerCommand, &[&str])> = vec![
        (
            PlayerCommand::Play { uri: uri.clone() },
            &[
                r#"{"type":"command","command":"play","uri":"spotify:track:4io2ZCGuqKnr3MSnDPk5ES"}"#,
            ],
        ),
        (
            PlayerCommand::Resume,
            &[r#"{"type":"command","command":"play"}"#],
        ),
        (
            PlayerCommand::Pause,
            &[r#"{"type":"command","command":"pause"}"#],
        ),
        (
            PlayerCommand::SkipNext,
            &[r#"{"type":"command","command":"skip_next"}"#],
        ),
        (
            PlayerCommand::SkipPrev,
            &[r#"{"type":"command","command":"skip_prev"}"#],
        ),
        (
            PlayerCommand::Seek { position_ms: 1234 },
            &[r#"{"type":"command","command":"seek","position_ms":1234}"#],
        ),
        (
            PlayerCommand::Seek { position_ms: 0 },
            &[r#"{"type":"command","command":"seek","position_ms":0}"#],
        ),
        (
            PlayerCommand::SetVolume { volume: 33 },
            &[r#"{"type":"command","command":"set_volume","volume":33}"#],
        ),
        (
            PlayerCommand::SetVolume { volume: 250 },
            &[r#"{"type":"command","command":"set_volume","volume":100}"#],
        ),
        (
            PlayerCommand::SetShuffle { enabled: true },
            &[r#"{"type":"command","command":"set_shuffle","enabled":true}"#],
        ),
        (
            PlayerCommand::SetShuffle { enabled: false },
            &[r#"{"type":"command","command":"set_shuffle","enabled":false}"#],
        ),
        (
            PlayerCommand::SetRepeat {
                mode: RepeatMode::Off,
            },
            &[
                r#"{"type":"command","command":"set_repeat_track","enabled":false}"#,
                r#"{"type":"command","command":"set_repeat_context","enabled":false}"#,
            ],
        ),
        (
            PlayerCommand::SetRepeat {
                mode: RepeatMode::Context,
            },
            &[
                r#"{"type":"command","command":"set_repeat_track","enabled":false}"#,
                r#"{"type":"command","command":"set_repeat_context","enabled":true}"#,
            ],
        ),
        (
            PlayerCommand::SetRepeat {
                mode: RepeatMode::Track,
            },
            &[
                r#"{"type":"command","command":"set_repeat_context","enabled":false}"#,
                r#"{"type":"command","command":"set_repeat_track","enabled":true}"#,
            ],
        ),
        (
            PlayerCommand::AddToQueue { uri },
            &[
                r#"{"type":"command","command":"add_to_queue","uri":"spotify:track:4io2ZCGuqKnr3MSnDPk5ES"}"#,
            ],
        ),
        (
            PlayerCommand::GetQueue { limit: 0 },
            &[r#"{"type":"command","command":"get_queue","limit":0}"#],
        ),
        (
            PlayerCommand::GetQueue { limit: 25 },
            &[r#"{"type":"command","command":"get_queue","limit":25}"#],
        ),
        (
            PlayerCommand::GetState,
            &[r#"{"type":"command","command":"get_state"}"#],
        ),
        (
            PlayerCommand::Activate,
            &[r#"{"type":"command","command":"activate"}"#],
        ),
        (
            PlayerCommand::Deactivate,
            &[r#"{"type":"command","command":"deactivate"}"#],
        ),
    ];
    for (command, expected) in cases {
        assert_eq!(encode_command(&command), expected, "{command:?}");
    }
    // Hostile input is escaped, never spliced into the frame.
    let frames = encode_command(&PlayerCommand::Play {
        uri: "x\",\"command\":\"pause".into(),
    });
    let value: serde_json::Value = serde_json::from_str(&frames[0]).unwrap();
    assert_eq!(value["command"], "play");
    assert_eq!(value["uri"], "x\",\"command\":\"pause");
}

#[test]
fn context_and_device_changed_documented_shapes() {
    let context = r#"{"type":"context_changed","context":{"uri":"spotify:album:x","entity_type":"album","decorations":{}}}"#;
    assert_eq!(
        decode_frame(context).unwrap(),
        vec![PlayerEvent::ContextChanged {
            uri: Some("spotify:album:x".into())
        }]
    );
    let cleared = r#"{"type":"context_changed","context":{"uri":"","entity_type":""}}"#;
    assert_eq!(
        decode_frame(cleared).unwrap(),
        vec![PlayerEvent::ContextChanged { uri: None }]
    );
    let device = r#"{"type":"device_changed","is_active":true,"device_name":"Kitchen speaker"}"#;
    assert_eq!(
        decode_frame(device).unwrap(),
        vec![PlayerEvent::DeviceChanged {
            is_active: true,
            device_name: Some("Kitchen speaker".into())
        }]
    );
}

#[test]
fn idle_status_maps_to_stopped() {
    let frame = r#"{"type":"playback_changed","status":"idle"}"#;
    assert_eq!(
        decode_frame(frame).unwrap(),
        vec![PlayerEvent::PlaybackChanged {
            status: sp_core::PlaybackStatus::Stopped
        }]
    );
}
