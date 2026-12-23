//! Shared by the tests of every part of the window: a filled-in state, and
//! the window (or one part of it) running without a real window.
//!
//! The harness refuses text it has no glyph for and widgets without an
//! accessible name, so a test that merely draws a part already checks both.

use eframe::egui::{Ui, vec2};
use egui_kittest::Harness;
use sp_core::{
    AppCommand, AppState, Collection, Config, ConnectDevice, DeviceInfo, EntityKind, Home, Load,
    LyricLine, Lyrics, MediaItem, Playback, PlaybackStatus, PositionAnchor, QueueItem,
    SearchResults, SoloistStatus, Track,
};

use crate::images::Images;
use crate::nav::{Cx, Route, View};

/// Everything a frame needs besides the state it shows.
pub struct World {
    pub view: View,
    /// The intents sent so far; see [~sent~].
    pub sent: Vec<AppCommand>,
    pub images: Images,
    pub config: Config,
    pub save_config: bool,
}

pub type Window = Harness<'static, World>;

pub fn item(kind: EntityKind, n: usize, name: &str, detail: &str) -> MediaItem {
    MediaItem {
        uri: format!("spotify:{}:{n}", kind.as_str()),
        kind,
        name: name.into(),
        detail: detail.into(),
        album: (kind == EntityKind::Track).then(|| "Afterhours Atlas".to_string()),
        duration_ms: (kind == EntityKind::Track).then_some(181_000 + n as u64 * 7_000),
        ..Default::default()
    }
}

/// A state with every list filled and a track playing: a playlist of ten
/// tracks is open (~spotify:playlist:0~, "Night Drive"), track 2 is playing
/// at 2:14 of 5:01, and five playlists, one album and one artist are in the
/// library.
/// A state with every list filled and a track playing.
pub fn sample() -> AppState {
    let mut state = AppState {
        soloist: SoloistStatus::Connected,
        device: Some(DeviceInfo {
            logged_in: true,
            is_active: true,
            device_name: "spotify-rust".into(),
        }),
        ..AppState::default()
    };
    let names = [
        "Glass Harbor",
        "Paper Lanterns",
        "Night Drive (Reprise)",
        "Slow Orbit",
        "Neon Monsoon",
        "Half Light",
        "Copper Wire",
        "Seventeen Floors",
        "Saltwater Radio",
        "Field Notes",
    ];
    let tracks: Vec<MediaItem> = names
        .iter()
        .enumerate()
        .map(|(n, name)| item(EntityKind::Track, n, name, "Kessler & Vane"))
        .collect();
    state.library.playlists = Load::Ready(
        [
            "Night Drive",
            "Focus, no words",
            "Monsoon Tapes",
            "Sunday Kitchen",
            "Late Shift",
        ]
        .iter()
        .enumerate()
        .map(|(n, name)| item(EntityKind::Playlist, n, name, "me"))
        .collect(),
    );
    state.library.albums = Load::Ready(vec![item(
        EntityKind::Album,
        0,
        "Low Tide Signals",
        "Mira Solen",
    )]);
    state.library.artists = Load::Ready(vec![item(EntityKind::Artist, 0, "Mira Solen", "")]);
    state.library.collection = Load::Ready(Collection {
        uri: "spotify:playlist:0".into(),
        kind: EntityKind::Playlist,
        name: "Night Drive".into(),
        detail: "me".into(),
        items: tracks.clone(),
        total: Some(48),
        ..Default::default()
    });
    state.library.search_query = "night".into();
    state.library.search = Load::Ready(SearchResults {
        tracks: tracks[..3].to_vec(),
        albums: vec![item(
            EntityKind::Album,
            1,
            "Afterhours Atlas",
            "Kessler & Vane · 2024",
        )],
        artists: vec![item(EntityKind::Artist, 1, "Kessler & Vane", "")],
        playlists: vec![item(EntityKind::Playlist, 9, "Night Owls", "someone")],
        ..Default::default()
    });
    state.library.lyrics = Load::Ready(Lyrics {
        track_uri: "spotify:track:2".into(),
        instrumental: false,
        lines: (0..12)
            .map(|n| LyricLine {
                time_ms: Some(n * 20_000),
                text: format!("A line of the song, number {}", n + 1),
            })
            .collect(),
    });
    state.library.devices = Load::Ready(vec![
        ConnectDevice {
            id: Some("a".into()),
            name: "spotify-rust".into(),
            kind: "Speaker".into(),
            is_active: true,
            volume: Some(40),
        },
        ConnectDevice {
            id: Some("b".into()),
            name: "Desk".into(),
            kind: "Computer".into(),
            is_active: false,
            volume: Some(100),
        },
    ]);
    state.queue.upcoming = tracks[3..7]
        .iter()
        .map(|t| QueueItem {
            track: Track {
                uri: t.uri.clone(),
                kind: EntityKind::Track,
                name: Some(t.name.clone()),
                duration_ms: t.duration_ms,
                ..Default::default()
            },
            ..Default::default()
        })
        .collect();
    state.library.home = Load::Ready(Home {
        recent: tracks[..4].to_vec(),
        top_tracks: tracks[4..8].to_vec(),
        top_artists: vec![
            item(EntityKind::Artist, 1, "Kessler & Vane", ""),
            item(EntityKind::Artist, 0, "Mira Solen", ""),
        ],
    });
    state.library.saved.insert("spotify:track:2".into(), true);
    state.library.saved.insert("spotify:track:3".into(), false);
    state.playback = Playback {
        status: PlaybackStatus::Playing,
        track: Some(Track {
            uri: "spotify:track:2".into(),
            kind: EntityKind::Track,
            name: Some("Night Drive (Reprise)".into()),
            duration_ms: Some(301_000),
            ..Default::default()
        }),
        anchor: Some(PositionAnchor {
            position_ms: 134_000,
            timestamp_ms: 1_000,
            speed: 1.0,
        }),
        volume: Some(40),
        ..Default::default()
    };
    state
}

const SIZE: (f32, f32) = (1280.0, 800.0);

fn harness(
    view: View,
    state: AppState,
    render: bool,
    size: (f32, f32),
    draw: impl Fn(&mut Ui, &mut View, &mut Cx<'_>) + 'static,
) -> Window {
    let mut builder = Harness::builder().with_size(vec2(size.0, size.1));
    if render {
        builder = builder.wgpu();
    }
    let world = World {
        view,
        sent: Vec::new(),
        images: Images::disabled(),
        config: Config::default(),
        save_config: false,
    };
    let mut harness = builder.build_ui_state(
        move |ui, world: &mut World| {
            crate::theme::apply_style(ui.ctx());
            let mut cx = Cx {
                state: &state,
                images: &mut world.images,
                out: &mut world.sent,
                now_ms: 1_000,
                config: &mut world.config,
                save_config: &mut world.save_config,
            };
            draw(ui, &mut world.view, &mut cx);
        },
        world,
    );
    // A fixed number of frames: some things animate (scrolling to a lyric).
    harness.run_steps(8);
    harness
}

/// The whole window showing `route` over `state`. `render` asks for a GPU
/// renderer, which only [`shot`] needs.
pub fn window(route: Route, state: AppState, render: bool) -> Window {
    let view = View {
        route,
        ..View::default()
    };
    harness(view, state, render, SIZE, crate::shell::draw)
}

/// One part of the window on its own, in a frame of the given size.
pub fn part(
    view: View,
    state: AppState,
    render: bool,
    size: (f32, f32),
    draw: impl Fn(&mut Ui, &mut View, &mut Cx<'_>) + 'static,
) -> Window {
    harness(view, state, render, size, move |ui, view, cx| {
        eframe::egui::CentralPanel::default().show(ui, |ui| draw(ui, view, cx));
    })
}

/// What the window has sent since the last call (after a few more frames).
pub fn sent(window: &mut Window) -> Vec<AppCommand> {
    window.run_steps(3);
    std::mem::take(&mut window.state_mut().sent)
}

/// True when pictures should be written; they need a GPU, so they are only
/// made when `SP_GUI_SHOTS` is set.
pub fn shots_wanted() -> bool {
    std::env::var_os("SP_GUI_SHOTS").is_some()
}

/// Writes the window to `target/sp-gui-shots/<name>.png` for a look by eye.
/// The window must have been made with `render` set.
pub fn shot(window: &mut Window, name: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/sp-gui-shots");
    std::fs::create_dir_all(&dir).unwrap();
    let image = window.render().expect("render");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}
