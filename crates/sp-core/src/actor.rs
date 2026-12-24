//! The headless core: one Tokio task that owns [`AppState`].
//!
//! Frontends send [`AppCommand`]s and render `Arc<AppState>` snapshots from a
//! `watch` channel. The playback backend is reached only through channels of
//! domain types, so this module does no I/O of its own.

use std::sync::Arc;

use tokio::sync::{mpsc, watch};
use tracing::{debug, warn};

use crate::command::{AppCommand, PlayerCommand};
use crate::config::now_unix_ms;
use crate::event::PlayerEvent;
use crate::library::{ApiData, ApiRequest, ApiRequestKind, ApiResponse, LIKED_SONGS_URI, Load};
use crate::model::EntityKind;
use crate::state::{AppState, AuthState, SoloistStatus};
use crate::uri::SpotifyUri;

const COMMAND_BUFFER: usize = 64;

/// Frontend-facing handle: cheap to clone, one per view.
#[derive(Debug, Clone)]
pub struct CoreHandle {
    commands: mpsc::Sender<AppCommand>,
    state: watch::Receiver<Arc<AppState>>,
}

impl CoreHandle {
    /// Queues an intent. Returns `false` if the core has stopped.
    pub async fn send(&self, command: AppCommand) -> bool {
        self.commands.send(command).await.is_ok()
    }

    /// Non-async variant for UI threads; returns `false` if the core has
    /// stopped or its queue is full.
    pub fn try_send(&self, command: AppCommand) -> bool {
        self.commands.try_send(command).is_ok()
    }

    /// Latest snapshot.
    pub fn snapshot(&self) -> Arc<AppState> {
        self.state.borrow().clone()
    }

    /// A receiver to await state changes on.
    pub fn subscribe(&self) -> watch::Receiver<Arc<AppState>> {
        self.state.clone()
    }
}

/// Reduces backend events and user intents into [`AppState`] snapshots.
pub struct CoreActor {
    commands: mpsc::Receiver<AppCommand>,
    events: mpsc::Receiver<PlayerEvent>,
    player: mpsc::Sender<PlayerCommand>,
    state_tx: watch::Sender<Arc<AppState>>,
    state: AppState,
    clock: fn() -> u64,
    api_requests: Option<mpsc::Sender<ApiRequest>>,
    api_responses: Option<mpsc::Receiver<ApiResponse>>,
    next_request_id: u64,
    pending: Pending,
    /// A step back that is half done: the track that was restarted and when,
    /// waiting for the engine to confirm before the second skip is sent.
    stepping_back: Option<(String, u64)>,
}

/// Ids of the Web API requests whose answers are still wanted. An answer
/// carrying any other id belongs to a superseded request and is dropped.
#[derive(Debug, Default)]
struct Pending {
    search: Option<u64>,
    playlists: Option<u64>,
    albums: Option<u64>,
    artists: Option<u64>,
    collection: Option<u64>,
    collection_page: Option<u64>,
    devices: Option<u64>,
    home: Option<u64>,
    /// Requests whose answers are merged into the state wherever they fit
    /// (library membership, playlist edits) instead of filling one slot.
    loose: std::collections::HashSet<u64>,
    /// URIs whose library membership has been asked about and not answered.
    checking: std::collections::HashSet<String>,
    lyrics: Option<u64>,
    /// Track the lyrics were last asked for; `None` until a frontend asks.
    lyrics_for: Option<String>,
}

async fn next_response(responses: &mut Option<mpsc::Receiver<ApiResponse>>) -> Option<ApiResponse> {
    match responses {
        Some(responses) => responses.recv().await,
        None => std::future::pending().await,
    }
}

impl CoreActor {
    /// Wires the actor to a backend's event stream and command sink.
    pub fn new(
        events: mpsc::Receiver<PlayerEvent>,
        player: mpsc::Sender<PlayerCommand>,
    ) -> (Self, CoreHandle) {
        let (command_tx, commands) = mpsc::channel(COMMAND_BUFFER);
        let state = AppState::default();
        let (state_tx, state_rx) = watch::channel(Arc::new(state.clone()));
        let actor = Self {
            commands,
            events,
            player,
            state_tx,
            state,
            clock: now_unix_ms,
            api_requests: None,
            api_responses: None,
            next_request_id: 0,
            pending: Pending::default(),
            stepping_back: None,
        };
        (
            actor,
            CoreHandle {
                commands: command_tx,
                state: state_rx,
            },
        )
    }

    /// Seeds the Web API session status shown to frontends.
    pub fn with_auth_state(mut self, auth: AuthState) -> Self {
        self.state.auth = auth;
        self.publish();
        self
    }

    /// Connects the Web API backend: requests go out on one channel and
    /// their answers come back on the other. Without it, library intents
    /// fail with a message instead of doing nothing.
    pub fn with_api(
        mut self,
        requests: mpsc::Sender<ApiRequest>,
        responses: mpsc::Receiver<ApiResponse>,
    ) -> Self {
        self.api_requests = Some(requests);
        self.api_responses = Some(responses);
        self
    }

    /// Overrides the wall clock (Unix epoch ms) — for deterministic tests.
    pub fn with_clock(mut self, clock: fn() -> u64) -> Self {
        self.clock = clock;
        self
    }

    /// Runs until [`AppCommand::Shutdown`] or until every [`CoreHandle`] is dropped.
    pub async fn run(mut self) {
        let mut events_open = true;
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    None | Some(AppCommand::Shutdown) => break,
                    Some(command) => self.handle_command(command).await,
                },
                event = self.events.recv(), if events_open => match event {
                    Some(event) => self.handle_event(event).await,
                    None => {
                        events_open = false;
                        // Keep a terminal status (e.g. BinaryExpired) visible.
                        if !self.state.soloist.is_terminal() {
                            self.state.apply(PlayerEvent::Status(SoloistStatus::Disconnected));
                        }
                    }
                },
                response = next_response(&mut self.api_responses) => match response {
                    Some(response) => self.handle_response(response),
                    None => {
                        self.api_responses = None;
                        self.api_requests = None;
                    }
                },
            }
            self.publish();
        }
        debug!("core actor stopped");
    }

    fn publish(&mut self) {
        if **self.state_tx.borrow() != self.state {
            self.state_tx.send_replace(Arc::new(self.state.clone()));
        }
    }

    async fn handle_event(&mut self, event: PlayerEvent) {
        // Event-driven follow-ups (never timer polling).
        let follow_up = match &event {
            PlayerEvent::TrackChanged(_) => Some(PlayerCommand::GetQueue { limit: 0 }),
            PlayerEvent::StateInvalidated => Some(PlayerCommand::GetState),
            _ => None,
        };
        let positional = matches!(
            event,
            PlayerEvent::PositionSync(_) | PlayerEvent::PlaybackSnapshot(_)
        );
        let broken = matches!(event, PlayerEvent::Error { .. } | PlayerEvent::Status(_));
        self.state.apply(event);
        self.refresh_lyrics();
        if let Some(command) = follow_up {
            self.dispatch(command).await;
        }
        self.finish_step_back(positional, broken).await;
    }

    /// "Previous" as people mean it: the track before this one.
    ///
    /// The engine's own skip restarts a track that is more than a few
    /// seconds in, and only a second skip from near the start goes back; two
    /// skips sent close together both restart. So past the start the skip is
    /// sent, and the second one follows when the engine has reported the
    /// restart (see `finish_step_back`).
    async fn previous(&mut self) {
        let now = (self.clock)();
        if let Some((_, started)) = &self.stepping_back
            && now.saturating_sub(*started) <= STEP_BACK_TIMEOUT_MS
        {
            // A step back is under way; a second press must not skip twice.
            return;
        }
        let has_previous =
            self.state.playback.actions.skip_prev || !self.state.queue.previous.is_empty();
        let past_start = self.state.progress_ms(now) > NEAR_START_MS;
        self.stepping_back = match &self.state.playback.track {
            Some(track) if has_previous && past_start => Some((track.uri.clone(), now)),
            // Near the start one skip goes back; with nothing before this
            // track, restarting is all there is.
            _ => None,
        };
        self.dispatch(PlayerCommand::SkipPrev).await;
    }

    /// Sends the second skip of a step back once the engine has restarted
    /// the track, and gives the step up if anything else happened first.
    async fn finish_step_back(&mut self, positional: bool, broken: bool) {
        let Some((uri, started)) = &self.stepping_back else {
            return;
        };
        let now = (self.clock)();
        let same_track = self
            .state
            .playback
            .track
            .as_ref()
            .is_some_and(|track| track.uri == *uri);
        let expired = now.saturating_sub(*started) > STEP_BACK_TIMEOUT_MS;
        if broken || expired || !same_track {
            self.stepping_back = None;
        } else if positional && self.state.progress_ms(now) <= NEAR_START_MS {
            self.stepping_back = None;
            self.dispatch(PlayerCommand::SkipPrev).await;
        }
    }

    async fn handle_command(&mut self, command: AppCommand) {
        let command = match command {
            AppCommand::Search { query } => return self.search(query),
            AppCommand::LoadPlaylists => return self.load_playlists(),
            AppCommand::OpenCollection { uri } => return self.open_collection(&uri),
            AppCommand::LoadMoreCollection => return self.load_more_collection(),
            AppCommand::LoadLibrary => {
                self.load_playlists();
                self.load_albums();
                return self.load_artists();
            }
            AppCommand::Previous => return self.previous().await,
            AppCommand::OpenLikedSongs => return self.open_liked_songs(),
            AppCommand::LoadHome => return self.load_home(),
            AppCommand::SetSaved { uri, saved } => {
                // Shown at once; a failure is reported and the next check
                // corrects it.
                self.state.library.saved.insert(uri.clone(), saved);
                return self.fire(if saved {
                    ApiRequestKind::Save { uri }
                } else {
                    ApiRequestKind::Unsave { uri }
                });
            }
            AppCommand::CheckSaved { uris } => return self.check_saved(uris),
            AppCommand::CreatePlaylist { name } => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    self.state.last_error = Some("a playlist needs a name".to_string());
                    return;
                }
                return self.fire(ApiRequestKind::CreatePlaylist { name });
            }
            AppCommand::RenamePlaylist { uri, name } => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    self.state.last_error = Some("a playlist needs a name".to_string());
                    return;
                }
                return self.fire(ApiRequestKind::RenamePlaylist { uri, name });
            }
            AppCommand::AddToPlaylist { playlist_uri, uris } => {
                if uris.is_empty() {
                    return;
                }
                return self.fire(ApiRequestKind::AddToPlaylist {
                    playlist: playlist_uri,
                    uris,
                });
            }
            AppCommand::RemoveFromPlaylist { playlist_uri, uris } => {
                if uris.is_empty() {
                    return;
                }
                // Shown at once in the open playlist.
                if let Load::Ready(open) = &mut self.state.library.collection
                    && open.uri == playlist_uri
                {
                    open.items.retain(|item| !uris.contains(&item.uri));
                }
                return self.fire(ApiRequestKind::RemoveFromPlaylist {
                    playlist: playlist_uri,
                    uris,
                });
            }
            AppCommand::MovePlaylistItem {
                playlist_uri,
                from,
                to,
            } => {
                if from == to {
                    return;
                }
                if let Load::Ready(open) = &mut self.state.library.collection
                    && open.uri == playlist_uri
                {
                    let (from, to) = (from as usize, to as usize);
                    if from >= open.items.len() || to >= open.items.len() {
                        return;
                    }
                    let item = open.items.remove(from);
                    open.items.insert(to, item);
                }
                return self.fire(ApiRequestKind::MovePlaylistItem {
                    playlist: playlist_uri,
                    from,
                    to,
                });
            }
            AppCommand::DeletePlaylist { uri } => {
                self.state.library.saved.insert(uri.clone(), false);
                return self.fire(ApiRequestKind::DeletePlaylist { uri });
            }
            AppCommand::LoadLyrics => {
                self.pending.lyrics_for = Some(String::new());
                return self.refresh_lyrics();
            }
            AppCommand::PlayThenQueue { uri, then } => {
                let before = self.state.last_error.clone();
                Box::pin(self.handle_command(AppCommand::Play { uri })).await;
                // Queue the rest only if the play itself was accepted.
                if self.state.last_error == before {
                    self.queue_all(then, PLAY_THEN_QUEUE_MAX).await;
                }
                return;
            }
            AppCommand::QueueAll { uris } => return self.queue_all(uris, QUEUE_ALL_MAX).await,
            AppCommand::LoadDevices => return self.devices(ApiRequestKind::Devices),
            AppCommand::TransferPlayback { device_id } => {
                return self.devices(ApiRequestKind::Transfer {
                    device_id,
                    play: self.state.playback.status.is_active(),
                });
            }
            other => other,
        };
        match self.resolve(command) {
            Ok(Some(player_command)) => {
                if let PlayerCommand::Seek { position_ms } = player_command {
                    self.state.pending_seek_ms = Some(position_ms);
                }
                self.dispatch(player_command).await;
            }
            Ok(None) => {}
            Err(message) => self.state.last_error = Some(message),
        }
    }

    async fn dispatch(&mut self, command: PlayerCommand) {
        if self.player.send(command).await.is_err() {
            warn!("playback backend is gone; dropping command");
            self.state.pending_seek_ms = None;
            self.state.last_error = Some("playback backend is not running".to_string());
        }
    }

    /// Turns an intent into a concrete backend command using current state.
    fn resolve(&mut self, command: AppCommand) -> Result<Option<PlayerCommand>, String> {
        let playback = &self.state.playback;
        Ok(Some(match command {
            AppCommand::Play { uri } => {
                let uri: SpotifyUri = uri.parse().map_err(|e: crate::CoreError| e.to_string())?;
                if !uri.is_playable() {
                    return Err(format!("{uri} is not playable"));
                }
                PlayerCommand::Play {
                    uri: uri.to_string(),
                }
            }
            AppCommand::Resume => PlayerCommand::Resume,
            AppCommand::Pause => PlayerCommand::Pause,
            AppCommand::TogglePlayPause => {
                if playback.status.is_active() {
                    PlayerCommand::Pause
                } else {
                    PlayerCommand::Resume
                }
            }
            AppCommand::Next => PlayerCommand::SkipNext,
            AppCommand::Seek { position_ms } => PlayerCommand::Seek {
                position_ms: clamp_to_duration(position_ms, playback.duration_ms()),
            },
            AppCommand::SeekRelative { delta_ms } => {
                let current = self.state.progress_ms((self.clock)());
                let target = current.saturating_add_signed(delta_ms);
                PlayerCommand::Seek {
                    position_ms: clamp_to_duration(target, playback.duration_ms()),
                }
            }
            AppCommand::SetVolume { volume } => PlayerCommand::SetVolume {
                volume: volume.min(100),
            },
            AppCommand::AdjustVolume { delta } => {
                let Some(current) = playback.volume else {
                    return Err("volume is not known yet".to_string());
                };
                let volume = (i32::from(current) + i32::from(delta)).clamp(0, 100);
                PlayerCommand::SetVolume {
                    volume: u8::try_from(volume).unwrap_or(100),
                }
            }
            AppCommand::SetShuffle { enabled } => PlayerCommand::SetShuffle { enabled },
            AppCommand::ToggleShuffle => PlayerCommand::SetShuffle {
                enabled: !playback.options.shuffle,
            },
            AppCommand::SetRepeat { mode } => PlayerCommand::SetRepeat { mode },
            AppCommand::CycleRepeat => PlayerCommand::SetRepeat {
                mode: playback.options.repeat.cycle(),
            },
            AppCommand::AddToQueue { uri } => {
                let uri: SpotifyUri = uri.parse().map_err(|e: crate::CoreError| e.to_string())?;
                if !uri.is_track() {
                    return Err(format!("only tracks can be queued, got {uri}"));
                }
                PlayerCommand::AddToQueue {
                    uri: uri.to_string(),
                }
            }
            AppCommand::RefreshQueue => PlayerCommand::GetQueue { limit: 0 },
            AppCommand::RefreshState => PlayerCommand::GetState,
            AppCommand::Activate => PlayerCommand::Activate,
            AppCommand::Deactivate => PlayerCommand::Deactivate,
            AppCommand::ClearError => {
                self.state.last_error = None;
                return Ok(None);
            }
            // Handled by the run loop or by `handle_command`.
            AppCommand::Shutdown
            | AppCommand::Search { .. }
            | AppCommand::LoadPlaylists
            | AppCommand::OpenCollection { .. }
            | AppCommand::LoadMoreCollection
            | AppCommand::LoadDevices
            | AppCommand::LoadLibrary
            | AppCommand::Previous
            | AppCommand::OpenLikedSongs
            | AppCommand::LoadHome
            | AppCommand::SetSaved { .. }
            | AppCommand::CheckSaved { .. }
            | AppCommand::CreatePlaylist { .. }
            | AppCommand::RenamePlaylist { .. }
            | AppCommand::AddToPlaylist { .. }
            | AppCommand::RemoveFromPlaylist { .. }
            | AppCommand::MovePlaylistItem { .. }
            | AppCommand::DeletePlaylist { .. }
            | AppCommand::LoadLyrics
            | AppCommand::PlayThenQueue { .. }
            | AppCommand::QueueAll { .. }
            | AppCommand::TransferPlayback { .. } => return Ok(None),
        }))
    }
}

/// How many tracks `PlayThenQueue` queues behind the one it plays.
const PLAY_THEN_QUEUE_MAX: usize = 50;
const QUEUE_ALL_MAX: usize = 100;
/// URIs one `CheckSaved` asks about (three Web API requests at most).
const CHECK_SAVED_MAX: usize = 120;
/// A position this close to the start counts as the start of the track: a
/// skip from here goes to the track before, well inside the engine's own
/// window for that.
const NEAR_START_MS: u64 = 1_000;
/// How long the second skip of a step back waits for the restart.
const STEP_BACK_TIMEOUT_MS: u64 = 3_000;
const NO_API: &str = "the Web API is not available";

// Web API intents. Nothing here waits: a request is queued for the backend
// and its answer arrives later through `handle_response`.
impl CoreActor {
    fn request(&mut self, kind: ApiRequestKind) -> Result<u64, String> {
        let Some(requests) = &self.api_requests else {
            return Err(NO_API.to_string());
        };
        self.next_request_id += 1;
        let id = self.next_request_id;
        requests
            .try_send(ApiRequest { id, kind })
            .map_err(|_| "the Web API backend is busy or has stopped".to_string())?;
        Ok(id)
    }

    fn search(&mut self, query: String) {
        let query = query.trim().to_string();
        let library = &mut self.state.library;
        library.search_query = query.clone();
        if query.is_empty() {
            library.search = Load::Idle;
            self.pending.search = None;
            return;
        }
        match self.request(ApiRequestKind::Search { query }) {
            Ok(id) => {
                self.pending.search = Some(id);
                self.state.library.search = Load::Loading;
            }
            Err(message) => {
                self.pending.search = None;
                self.state.library.search = Load::Failed(message);
            }
        }
    }

    fn load_playlists(&mut self) {
        match self.request(ApiRequestKind::Playlists) {
            Ok(id) => {
                self.pending.playlists = Some(id);
                // Keep showing the list we have while it is refreshed.
                if self.state.library.playlists.ready().is_none() {
                    self.state.library.playlists = Load::Loading;
                }
            }
            Err(message) => {
                self.pending.playlists = None;
                self.state.library.playlists = Load::Failed(message);
            }
        }
    }

    /// Queues the track URIs among `uris`, up to `max`; anything else is skipped.
    async fn queue_all(&mut self, uris: Vec<String>, max: usize) {
        let tracks = uris
            .iter()
            .filter_map(|uri| uri.parse::<SpotifyUri>().ok())
            .filter(SpotifyUri::is_track)
            .take(max);
        for uri in tracks {
            self.dispatch(PlayerCommand::AddToQueue {
                uri: uri.to_string(),
            })
            .await;
        }
    }

    fn load_albums(&mut self) {
        match self.request(ApiRequestKind::SavedAlbums) {
            Ok(id) => {
                self.pending.albums = Some(id);
                if self.state.library.albums.ready().is_none() {
                    self.state.library.albums = Load::Loading;
                }
            }
            Err(message) => self.state.library.albums = Load::Failed(message),
        }
    }

    fn load_artists(&mut self) {
        match self.request(ApiRequestKind::FollowedArtists) {
            Ok(id) => {
                self.pending.artists = Some(id);
                if self.state.library.artists.ready().is_none() {
                    self.state.library.artists = Load::Loading;
                }
            }
            Err(message) => self.state.library.artists = Load::Failed(message),
        }
    }

    fn open_liked_songs(&mut self) {
        self.pending.collection_page = None;
        self.state.library.collection = match self.request(ApiRequestKind::LikedSongs { offset: 0 })
        {
            Ok(id) => {
                self.pending.collection = Some(id);
                Load::Loading
            }
            Err(message) => {
                self.pending.collection = None;
                Load::Failed(message)
            }
        };
    }

    /// Asks for the playing track's lyrics if a frontend wants lyrics and the
    /// ones we have (or are waiting for) belong to another track.
    fn refresh_lyrics(&mut self) {
        let Some(asked_for) = &self.pending.lyrics_for else {
            return;
        };
        let Some(track) = &self.state.playback.track else {
            return;
        };
        if *asked_for == track.uri {
            return;
        }
        let Some(name) = track.name.clone() else {
            return;
        };
        let kind = ApiRequestKind::Lyrics {
            track_uri: track.uri.clone(),
            name,
            // The first artist alone matches better than the whole list.
            artist: track
                .artists
                .iter()
                .find_map(|a| a.name.clone())
                .unwrap_or_default(),
            album: track.album.as_ref().and_then(|a| a.name.clone()),
            duration_ms: track.duration_ms,
        };
        self.pending.lyrics_for = Some(track.uri.clone());
        match self.request(kind) {
            Ok(id) => {
                self.pending.lyrics = Some(id);
                self.state.library.lyrics = Load::Loading;
            }
            Err(message) => {
                self.pending.lyrics = None;
                self.state.library.lyrics = Load::Failed(message);
            }
        }
    }

    /// Sends a request whose answer is merged in wherever it fits; a failure
    /// to send, or of the request, becomes `last_error`.
    fn fire(&mut self, kind: ApiRequestKind) {
        match self.request(kind) {
            Ok(id) => {
                self.pending.loose.insert(id);
            }
            Err(message) => self.state.last_error = Some(message),
        }
    }

    fn load_home(&mut self) {
        match self.request(ApiRequestKind::Home) {
            Ok(id) => {
                self.pending.home = Some(id);
                if self.state.library.home.ready().is_none() {
                    self.state.library.home = Load::Loading;
                }
            }
            Err(message) => self.state.library.home = Load::Failed(message),
        }
    }

    /// Asks about the URIs whose membership is neither known nor on its way.
    fn check_saved(&mut self, uris: Vec<String>) {
        let unknown: Vec<String> = uris
            .into_iter()
            .filter(|uri| {
                !self.state.library.saved.contains_key(uri) && !self.pending.checking.contains(uri)
            })
            .take(CHECK_SAVED_MAX)
            .collect();
        if unknown.is_empty() {
            return;
        }
        match self.request(ApiRequestKind::Contains {
            uris: unknown.clone(),
        }) {
            Ok(id) => {
                self.pending.loose.insert(id);
                self.pending.checking.extend(unknown);
            }
            // Not worth an error message: hearts simply stay unknown.
            Err(message) => debug!(%message, "could not check the library"),
        }
    }

    /// Re-reads what a playlist edit changed, keeping what is on screen until
    /// the fresh copy arrives.
    fn after_edit(&mut self, playlist: Option<String>, playlists: bool) {
        if playlists {
            self.load_playlists();
        }
        let open = self
            .state
            .library
            .collection
            .ready()
            .map(|collection| collection.uri.clone());
        if let (Some(changed), Some(open)) = (playlist, open)
            && changed == open
            && let Ok(id) = self.request(ApiRequestKind::Collection {
                uri: open,
                offset: 0,
            })
        {
            self.pending.collection = Some(id);
            self.pending.collection_page = None;
        }
    }

    /// Both device requests are answered with the device list.
    fn devices(&mut self, kind: ApiRequestKind) {
        match self.request(kind) {
            Ok(id) => {
                self.pending.devices = Some(id);
                if self.state.library.devices.ready().is_none() {
                    self.state.library.devices = Load::Loading;
                }
            }
            Err(message) => {
                self.pending.devices = None;
                self.state.library.devices = Load::Failed(message);
            }
        }
    }

    fn open_collection(&mut self, uri: &str) {
        self.pending.collection = None;
        self.pending.collection_page = None;
        let outcome = uri
            .parse::<SpotifyUri>()
            .map_err(|e: crate::CoreError| e.to_string())
            .and_then(|uri| match uri.kind() {
                EntityKind::Playlist
                | EntityKind::Album
                | EntityKind::Artist
                | EntityKind::Show
                | EntityKind::Audiobook => Ok(uri),
                kind => Err(format!("a {} cannot be opened", kind.as_str())),
            })
            .and_then(|uri| {
                self.request(ApiRequestKind::Collection {
                    uri: uri.to_string(),
                    offset: 0,
                })
            });
        self.state.library.collection = match outcome {
            Ok(id) => {
                self.pending.collection = Some(id);
                Load::Loading
            }
            Err(message) => Load::Failed(message),
        };
    }

    fn load_more_collection(&mut self) {
        let Load::Ready(collection) = &self.state.library.collection else {
            return;
        };
        let (Some(offset), false) = (collection.next_offset, collection.loading_more) else {
            return;
        };
        let kind = if collection.uri == LIKED_SONGS_URI {
            ApiRequestKind::LikedSongs { offset }
        } else {
            ApiRequestKind::Collection {
                uri: collection.uri.clone(),
                offset,
            }
        };
        match self.request(kind) {
            Ok(id) => {
                self.pending.collection_page = Some(id);
                if let Load::Ready(collection) = &mut self.state.library.collection {
                    collection.loading_more = true;
                }
            }
            Err(message) => self.state.last_error = Some(message),
        }
    }

    fn handle_response(&mut self, response: ApiResponse) {
        let ApiResponse { id, result } = response;
        // A cached answer is shown at once and the request stays open for
        // the fresh one.
        let (result, cached) = match result {
            Ok(ApiData::Cached(data)) => (Ok(*data), true),
            other => (other, false),
        };
        match &result {
            // Lyrics come from elsewhere and say nothing about the session.
            Ok(ApiData::Lyrics(_)) => {}
            Ok(_) => {
                self.state.library.quota_until_ms = None;
                if !matches!(self.state.auth, AuthState::LoggedIn { .. }) {
                    self.state.auth = AuthState::LoggedIn {
                        refresh_expires_in_days: None,
                    };
                }
            }
            Err(failure) => {
                if let Some(auth) = &failure.auth {
                    self.state.auth = auth.clone();
                }
                if let Some(secs) = failure.quota_retry_after_secs {
                    self.state.library.quota_until_ms =
                        Some((self.clock)().saturating_add(secs.saturating_mul(1000)));
                }
            }
        }
        let library = &mut self.state.library;
        if self.pending.search == Some(id) {
            if !cached {
                self.pending.search = None;
            }
            library.search = match result {
                Ok(ApiData::Search(results)) => Load::Ready(results),
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.playlists == Some(id) {
            if !cached {
                self.pending.playlists = None;
            }
            library.playlists = match result {
                Ok(ApiData::Playlists(playlists)) => Load::Ready(playlists),
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.albums == Some(id) {
            if !cached {
                self.pending.albums = None;
            }
            library.albums = match result {
                Ok(ApiData::SavedAlbums(albums)) => Load::Ready(albums),
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.artists == Some(id) {
            if !cached {
                self.pending.artists = None;
            }
            library.artists = match result {
                Ok(ApiData::FollowedArtists(artists)) => Load::Ready(artists),
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.home == Some(id) {
            if !cached {
                self.pending.home = None;
            }
            library.home = match result {
                Ok(ApiData::Home(home)) => Load::Ready(home),
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.loose.remove(&id) {
            match result {
                Ok(ApiData::Saved(answers)) => {
                    for (uri, saved) in answers {
                        self.pending.checking.remove(&uri);
                        library.saved.insert(uri, saved);
                    }
                }
                Ok(ApiData::Changed {
                    playlist,
                    playlists,
                }) => self.after_edit(playlist, playlists),
                Ok(_) => self.state.last_error = Some(MISMATCH.to_string()),
                Err(failure) => {
                    // Whatever was being checked may be asked about again.
                    self.pending.checking.clear();
                    self.state.last_error = Some(failure.message);
                }
            }
        } else if self.pending.lyrics == Some(id) {
            self.pending.lyrics = None;
            library.lyrics = match result {
                Ok(ApiData::Lyrics(lyrics)) => Load::Ready(lyrics),
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.devices == Some(id) {
            if !cached {
                self.pending.devices = None;
            }
            match result {
                Ok(ApiData::Devices(devices)) => library.devices = Load::Ready(devices),
                Ok(_) => library.devices = Load::Failed(MISMATCH.to_string()),
                // Keep a list we already have; a failed transfer is an error
                // to show, not a reason to forget the devices.
                Err(failure) if library.devices.ready().is_some() => {
                    self.state.last_error = Some(failure.message);
                }
                Err(failure) => library.devices = Load::Failed(failure.message),
            }
        } else if self.pending.collection == Some(id) {
            if !cached {
                self.pending.collection = None;
            }
            library.collection = match result {
                Ok(ApiData::Collection(mut collection)) => {
                    collection.loading_more = false;
                    if collection.uri == LIKED_SONGS_URI {
                        // Being in the liked songs is being saved.
                        for item in &collection.items {
                            library.saved.insert(item.uri.clone(), true);
                        }
                    }
                    Load::Ready(collection)
                }
                Ok(_) => Load::Failed(MISMATCH.to_string()),
                Err(failure) => Load::Failed(failure.message),
            };
        } else if self.pending.collection_page == Some(id) {
            self.pending.collection_page = None;
            let Load::Ready(open) = &mut library.collection else {
                return;
            };
            open.loading_more = false;
            match result {
                Ok(ApiData::Collection(page)) if page.uri == open.uri => {
                    open.items.extend(page.items);
                    open.next_offset = page.next_offset;
                    if page.total.is_some() {
                        open.total = page.total;
                    }
                }
                Ok(_) => self.state.last_error = Some(MISMATCH.to_string()),
                Err(failure) => self.state.last_error = Some(failure.message),
            }
        } else {
            debug!(id, "dropping the answer to a superseded Web API request");
        }
    }
}

const MISMATCH: &str = "the Web API backend answered with the wrong kind of data";

fn clamp_to_duration(position_ms: u64, duration_ms: Option<u64>) -> u64 {
    match duration_ms {
        Some(duration) => position_ms.min(duration),
        None => position_ms,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::model::{
        Playback, PlaybackOptions, PlaybackStatus, PositionAnchor, RepeatMode, Track,
    };

    struct Harness {
        handle: CoreHandle,
        events: mpsc::Sender<PlayerEvent>,
        player: mpsc::Receiver<PlayerCommand>,
        state: watch::Receiver<Arc<AppState>>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn wait_state(
        state: &mut watch::Receiver<Arc<AppState>>,
        predicate: impl Fn(&AppState) -> bool,
    ) -> Arc<AppState> {
        tokio::time::timeout(Duration::from_secs(2), state.wait_for(|s| predicate(s)))
            .await
            .expect("timed out waiting for state")
            .expect("state channel closed")
            .clone()
    }

    fn spawn() -> Harness {
        let (events, event_rx) = mpsc::channel(16);
        let (player_tx, player) = mpsc::channel(16);
        let (actor, handle) = CoreActor::new(event_rx, player_tx);
        let state = handle.subscribe();
        let task = tokio::spawn(actor.with_clock(|| 5_000).run());
        Harness {
            handle,
            events,
            player,
            state,
            task,
        }
    }

    impl Harness {
        async fn next_player_command(&mut self) -> PlayerCommand {
            tokio::time::timeout(Duration::from_secs(2), self.player.recv())
                .await
                .expect("timed out waiting for a player command")
                .expect("player channel closed")
        }

        async fn wait_for(&mut self, predicate: impl Fn(&AppState) -> bool) -> Arc<AppState> {
            wait_state(&mut self.state, predicate).await
        }

        async fn seed_playing(&mut self) {
            let snapshot = Playback {
                status: PlaybackStatus::Playing,
                track: Some(Track {
                    uri: "spotify:track:a".into(),
                    duration_ms: Some(100_000),
                    ..Default::default()
                }),
                anchor: Some(PositionAnchor {
                    position_ms: 20_000,
                    timestamp_ms: 1_000,
                    speed: 1.0,
                }),
                volume: Some(95),
                options: PlaybackOptions {
                    shuffle: true,
                    repeat: RepeatMode::Context,
                    playback_speed: 1.0,
                },
                ..Default::default()
            };
            self.events
                .send(PlayerEvent::PlaybackSnapshot(Box::new(snapshot)))
                .await
                .unwrap();
            self.wait_for(|s| s.playback.status == PlaybackStatus::Playing)
                .await;
        }
    }

    #[tokio::test]
    async fn resolves_toggles_from_state() {
        let mut h = spawn();
        // Nothing playing yet: toggle resumes.
        assert!(h.handle.send(AppCommand::TogglePlayPause).await);
        assert_eq!(h.next_player_command().await, PlayerCommand::Resume);

        h.seed_playing().await;
        h.handle.send(AppCommand::TogglePlayPause).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::Pause);
        h.handle.send(AppCommand::ToggleShuffle).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetShuffle { enabled: false }
        );
        h.handle.send(AppCommand::CycleRepeat).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetRepeat {
                mode: RepeatMode::Track
            }
        );
        h.handle.send(AppCommand::AdjustVolume { delta: 20 }).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetVolume { volume: 100 }
        );
        h.handle
            .send(AppCommand::AdjustVolume { delta: -200 })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetVolume { volume: 0 }
        );
        h.handle.send(AppCommand::SetVolume { volume: 250 }).await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::SetVolume { volume: 100 }
        );
    }

    #[tokio::test]
    async fn seek_is_optimistic_until_position_sync() {
        let mut h = spawn();
        h.seed_playing().await;

        // Clock is pinned at 5_000 => interpolated position is 24_000.
        h.handle
            .send(AppCommand::SeekRelative { delta_ms: 10_000 })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Seek {
                position_ms: 34_000
            }
        );
        let state = h.wait_for(|s| s.pending_seek_ms.is_some()).await;
        assert_eq!(state.progress_ms(5_000), 34_000);

        h.events
            .send(PlayerEvent::PositionSync(PositionAnchor {
                position_ms: 34_050,
                timestamp_ms: 5_000,
                speed: 1.0,
            }))
            .await
            .unwrap();
        let state = h.wait_for(|s| s.pending_seek_ms.is_none()).await;
        assert_eq!(state.progress_ms(5_000), 34_050);

        // Relative seeks clamp at both ends; absolute seeks clamp to duration.
        h.handle
            .send(AppCommand::SeekRelative { delta_ms: -999_999 })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Seek { position_ms: 0 }
        );
        h.handle
            .send(AppCommand::Seek {
                position_ms: 999_999,
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Seek {
                position_ms: 100_000
            }
        );
    }

    #[tokio::test]
    async fn validates_uris_before_dispatch() {
        let mut h = spawn();
        h.handle
            .send(AppCommand::Play {
                uri: "https://open.spotify.com/album/abc123?si=x".into(),
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Play {
                uri: "spotify:album:abc123".into()
            }
        );

        h.handle
            .send(AppCommand::Play {
                uri: "not a uri".into(),
            })
            .await;
        let state = h.wait_for(|s| s.last_error.is_some()).await;
        assert!(
            state
                .last_error
                .as_deref()
                .unwrap()
                .contains("invalid Spotify URI")
        );

        h.handle.send(AppCommand::ClearError).await;
        h.wait_for(|s| s.last_error.is_none()).await;

        h.handle
            .send(AppCommand::AddToQueue {
                uri: "spotify:album:abc123".into(),
            })
            .await;
        let state = h.wait_for(|s| s.last_error.is_some()).await;
        assert!(
            state
                .last_error
                .as_deref()
                .unwrap()
                .contains("only tracks can be queued")
        );

        h.handle
            .send(AppCommand::AddToQueue {
                uri: "spotify:track:abc123".into(),
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::AddToQueue {
                uri: "spotify:track:abc123".into()
            }
        );
        assert!(
            h.player.try_recv().is_err(),
            "rejected commands must not reach the backend"
        );
    }

    #[tokio::test]
    async fn events_trigger_follow_up_requests() {
        let mut h = spawn();
        h.events
            .send(PlayerEvent::TrackChanged(Box::new(Track {
                uri: "spotify:track:b".into(),
                ..Default::default()
            })))
            .await
            .unwrap();
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::GetQueue { limit: 0 }
        );
        h.events.send(PlayerEvent::StateInvalidated).await.unwrap();
        assert_eq!(h.next_player_command().await, PlayerCommand::GetState);
    }

    #[tokio::test]
    async fn backend_loss_keeps_terminal_status_and_core_alive() {
        let Harness {
            handle,
            events,
            player,
            mut state,
            task,
        } = spawn();
        events
            .send(PlayerEvent::Status(SoloistStatus::BinaryExpired))
            .await
            .unwrap();
        wait_state(&mut state, |s| s.soloist == SoloistStatus::BinaryExpired).await;
        drop(events);
        drop(player);

        handle.send(AppCommand::Pause).await;
        let snapshot = wait_state(&mut state, |s| s.last_error.is_some()).await;
        assert_eq!(snapshot.soloist, SoloistStatus::BinaryExpired);
        assert_eq!(
            snapshot.last_error.as_deref(),
            Some("playback backend is not running")
        );

        assert!(handle.send(AppCommand::Shutdown).await);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn non_terminal_backend_loss_becomes_disconnected() {
        let Harness {
            handle: _handle,
            events,
            player: _player,
            mut state,
            task: _task,
        } = spawn();
        events
            .send(PlayerEvent::Status(SoloistStatus::Connected))
            .await
            .unwrap();
        wait_state(&mut state, |s| s.soloist == SoloistStatus::Connected).await;
        drop(events);
        wait_state(&mut state, |s| s.soloist == SoloistStatus::Disconnected).await;
    }

    #[tokio::test]
    async fn stops_when_all_handles_drop() {
        let h = spawn();
        let Harness {
            handle,
            task,
            events: _events,
            player: _player,
            state: _state,
        } = h;
        drop(handle);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }

    fn spawn_with_api() -> (
        Harness,
        mpsc::Receiver<ApiRequest>,
        mpsc::Sender<ApiResponse>,
    ) {
        let (events, event_rx) = mpsc::channel(16);
        let (player_tx, player) = mpsc::channel(16);
        let (request_tx, requests) = mpsc::channel(16);
        let (responses, response_rx) = mpsc::channel(16);
        let (actor, handle) = CoreActor::new(event_rx, player_tx);
        let state = handle.subscribe();
        let task = tokio::spawn(
            actor
                .with_clock(|| 5_000)
                .with_api(request_tx, response_rx)
                .run(),
        );
        let harness = Harness {
            handle,
            events,
            player,
            state,
            task,
        };
        (harness, requests, responses)
    }

    async fn next_request(requests: &mut mpsc::Receiver<ApiRequest>) -> ApiRequest {
        tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .expect("timed out waiting for an api request")
            .expect("api request channel closed")
    }

    fn item(uri: &str) -> crate::MediaItem {
        crate::MediaItem {
            uri: uri.into(),
            kind: EntityKind::Track,
            name: uri.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn library_intents_fail_visibly_without_a_web_api_backend() {
        let mut h = spawn();
        h.handle
            .send(AppCommand::Search { query: "x".into() })
            .await;
        let state = h
            .wait_for(|s| matches!(s.library.search, Load::Failed(_)))
            .await;
        assert_eq!(state.library.search, Load::Failed(NO_API.into()));
        h.handle.send(AppCommand::Shutdown).await;
        h.task.await.unwrap();
    }

    #[tokio::test]
    async fn only_the_latest_search_is_shown() {
        let (mut h, mut requests, responses) = spawn_with_api();
        h.handle
            .send(AppCommand::Search {
                query: " first ".into(),
            })
            .await;
        let first = next_request(&mut requests).await;
        assert_eq!(
            first.kind,
            ApiRequestKind::Search {
                query: "first".into()
            }
        );
        h.handle
            .send(AppCommand::Search {
                query: "second".into(),
            })
            .await;
        let second = next_request(&mut requests).await;
        h.wait_for(|s| s.library.search_query == "second").await;

        let results = |uri: &str| crate::SearchResults {
            tracks: vec![item(uri)],
            ..Default::default()
        };
        // The answer to the superseded search arrives late and is ignored.
        responses
            .send(ApiResponse {
                id: first.id,
                result: Ok(ApiData::Search(results("spotify:track:old"))),
            })
            .await
            .unwrap();
        responses
            .send(ApiResponse {
                id: second.id,
                result: Ok(ApiData::Search(results("spotify:track:new"))),
            })
            .await
            .unwrap();
        let state = h.wait_for(|s| s.library.search.ready().is_some()).await;
        assert_eq!(
            state.library.search.ready().unwrap().tracks[0].uri,
            "spotify:track:new"
        );
        assert!(matches!(state.auth, AuthState::LoggedIn { .. }));

        // An empty query clears the results without a request.
        h.handle
            .send(AppCommand::Search { query: "  ".into() })
            .await;
        h.wait_for(|s| s.library.search == Load::Idle).await;
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_collection_opens_and_pages_are_appended() {
        let (mut h, mut requests, responses) = spawn_with_api();
        h.handle
            .send(AppCommand::OpenCollection {
                uri: "spotify:track:6rqhFgbbKwnb9MLmUQDhG6".into(),
            })
            .await;
        h.wait_for(|s| matches!(s.library.collection, Load::Failed(_)))
            .await;

        let uri = "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M";
        h.handle
            .send(AppCommand::OpenCollection {
                uri: format!("https://open.spotify.com/playlist/{}", &uri[17..]),
            })
            .await;
        let open = next_request(&mut requests).await;
        assert_eq!(
            open.kind,
            ApiRequestKind::Collection {
                uri: uri.into(),
                offset: 0
            }
        );
        let page = |items: Vec<crate::MediaItem>, next_offset| crate::Collection {
            uri: uri.into(),
            kind: EntityKind::Playlist,
            name: "Mix".into(),
            items,
            total: Some(3),
            next_offset,
            ..Default::default()
        };
        responses
            .send(ApiResponse {
                id: open.id,
                result: Ok(ApiData::Collection(page(
                    vec![item("spotify:track:a"), item("spotify:track:b")],
                    Some(2),
                ))),
            })
            .await
            .unwrap();
        h.wait_for(|s| s.library.collection.ready().is_some()).await;

        h.handle.send(AppCommand::LoadMoreCollection).await;
        // A second request while the first is outstanding sends nothing.
        h.handle.send(AppCommand::LoadMoreCollection).await;
        let more = next_request(&mut requests).await;
        assert_eq!(
            more.kind,
            ApiRequestKind::Collection {
                uri: uri.into(),
                offset: 2
            }
        );
        h.wait_for(|s| s.library.collection.ready().is_some_and(|c| c.loading_more))
            .await;
        responses
            .send(ApiResponse {
                id: more.id,
                result: Ok(ApiData::Collection(page(
                    vec![item("spotify:track:c")],
                    None,
                ))),
            })
            .await
            .unwrap();
        let state = h
            .wait_for(|s| {
                s.library
                    .collection
                    .ready()
                    .is_some_and(|c| c.items.len() == 3)
            })
            .await;
        let collection = state.library.collection.ready().unwrap();
        assert_eq!(collection.next_offset, None);
        assert!(!collection.loading_more);
        assert!(requests.try_recv().is_err());

        // Nothing further to load.
        h.handle.send(AppCommand::LoadMoreCollection).await;
        h.handle.send(AppCommand::ClearError).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_transfer_keeps_the_play_state_and_refreshes_the_devices() {
        let (mut h, mut requests, responses) = spawn_with_api();
        h.seed_playing().await;
        h.handle
            .send(AppCommand::TransferPlayback {
                device_id: "dev1".into(),
            })
            .await;
        let request = next_request(&mut requests).await;
        assert_eq!(
            request.kind,
            ApiRequestKind::Transfer {
                device_id: "dev1".into(),
                play: true
            }
        );
        let device = crate::ConnectDevice {
            id: Some("dev1".into()),
            name: "Desk".into(),
            is_active: true,
            ..Default::default()
        };
        responses
            .send(ApiResponse {
                id: request.id,
                result: Ok(ApiData::Devices(vec![device.clone()])),
            })
            .await
            .unwrap();
        let state = h.wait_for(|s| s.library.devices.ready().is_some()).await;
        assert_eq!(state.library.devices.ready().unwrap(), &vec![device]);

        // A later failure keeps the list and is shown as an error.
        h.handle.send(AppCommand::LoadDevices).await;
        let request = next_request(&mut requests).await;
        assert_eq!(request.kind, ApiRequestKind::Devices);
        responses
            .send(ApiResponse {
                id: request.id,
                result: Err(crate::ApiFailure {
                    message: "offline".into(),
                    ..Default::default()
                }),
            })
            .await
            .unwrap();
        let state = h.wait_for(|s| s.last_error.is_some()).await;
        assert_eq!(state.last_error.as_deref(), Some("offline"));
        assert!(state.library.devices.ready().is_some());
    }

    #[tokio::test]
    async fn play_then_queue_plays_first_and_queues_only_tracks() {
        let mut h = spawn();
        h.handle
            .send(AppCommand::PlayThenQueue {
                uri: "spotify:track:6rqhFgbbKwnb9MLmUQDhG6".into(),
                then: vec![
                    "spotify:track:4uLU6hMCjMI75M1A2tKUQC".into(),
                    "spotify:episode:512ojhOuo1ktJprKbVcKyQ".into(),
                    "not a uri".into(),
                    "spotify:track:1301WleyT98MSxVHPZCA6M".into(),
                ],
            })
            .await;
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::Play {
                uri: "spotify:track:6rqhFgbbKwnb9MLmUQDhG6".into()
            }
        );
        for id in ["4uLU6hMCjMI75M1A2tKUQC", "1301WleyT98MSxVHPZCA6M"] {
            assert_eq!(
                h.next_player_command().await,
                PlayerCommand::AddToQueue {
                    uri: format!("spotify:track:{id}")
                }
            );
        }
        // A play that is rejected queues nothing.
        h.handle
            .send(AppCommand::PlayThenQueue {
                uri: "nonsense".into(),
                then: vec!["spotify:track:4uLU6hMCjMI75M1A2tKUQC".into()],
            })
            .await;
        h.wait_for(|s| s.last_error.is_some()).await;
        h.handle.send(AppCommand::Pause).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::Pause);
    }

    #[tokio::test]
    async fn a_cached_answer_is_shown_and_then_replaced_by_the_fresh_one() {
        let (mut h, mut requests, responses) = spawn_with_api();
        h.handle.send(AppCommand::LoadLibrary).await;
        let playlists = next_request(&mut requests).await;
        assert_eq!(playlists.kind, ApiRequestKind::Playlists);
        assert_eq!(
            next_request(&mut requests).await.kind,
            ApiRequestKind::SavedAlbums
        );
        assert_eq!(
            next_request(&mut requests).await.kind,
            ApiRequestKind::FollowedArtists
        );
        let answer = |uri: &str, cached: bool| {
            let data = ApiData::Playlists(vec![item(uri)]);
            ApiResponse {
                id: playlists.id,
                result: Ok(if cached {
                    ApiData::Cached(Box::new(data))
                } else {
                    data
                }),
            }
        };
        responses
            .send(answer("spotify:playlist:old", true))
            .await
            .unwrap();
        let state = h.wait_for(|s| s.library.playlists.ready().is_some()).await;
        assert_eq!(
            state.library.playlists.ready().unwrap()[0].uri,
            "spotify:playlist:old"
        );
        responses
            .send(answer("spotify:playlist:new", false))
            .await
            .unwrap();
        h.wait_for(|s| {
            s.library
                .playlists
                .ready()
                .is_some_and(|p| p[0].uri == "spotify:playlist:new")
        })
        .await;
        // The request is closed now: a third answer is ignored.
        responses
            .send(answer("spotify:playlist:late", false))
            .await
            .unwrap();
        h.handle.send(AppCommand::OpenLikedSongs).await;
        let liked = next_request(&mut requests).await;
        assert_eq!(liked.kind, ApiRequestKind::LikedSongs { offset: 0 });
        responses
            .send(ApiResponse {
                id: liked.id,
                result: Ok(ApiData::Collection(crate::Collection {
                    uri: LIKED_SONGS_URI.into(),
                    name: "Liked Songs".into(),
                    items: vec![item("spotify:track:a")],
                    next_offset: Some(50),
                    ..Default::default()
                })),
            })
            .await
            .unwrap();
        let state = h.wait_for(|s| s.library.collection.ready().is_some()).await;
        assert_eq!(
            state.library.playlists.ready().unwrap()[0].uri,
            "spotify:playlist:new"
        );
        // Further pages of the liked songs come from their own endpoint.
        h.handle.send(AppCommand::LoadMoreCollection).await;
        assert_eq!(
            next_request(&mut requests).await.kind,
            ApiRequestKind::LikedSongs { offset: 50 }
        );
    }

    #[tokio::test]
    async fn hearts_are_optimistic_and_checks_ask_only_about_the_unknown() {
        let (mut h, mut requests, responses) = spawn_with_api();
        let track = |n: u32| format!("spotify:track:{n:022}");
        h.handle
            .send(AppCommand::SetSaved {
                uri: track(1),
                saved: true,
            })
            .await;
        let save = next_request(&mut requests).await;
        assert_eq!(save.kind, ApiRequestKind::Save { uri: track(1) });
        // Shown before the server has answered.
        let state = h.wait_for(|s| !s.library.saved.is_empty()).await;
        assert_eq!(state.library.saved.get(&track(1)), Some(&true));

        // Known URIs, and ones already being asked about, are left out.
        let check = |uris: Vec<String>| AppCommand::CheckSaved { uris };
        h.handle
            .send(check(vec![track(1), track(2), track(3)]))
            .await;
        let first = next_request(&mut requests).await;
        assert_eq!(
            first.kind,
            ApiRequestKind::Contains {
                uris: vec![track(2), track(3)]
            }
        );
        h.handle.send(check(vec![track(2), track(4)])).await;
        let second = next_request(&mut requests).await;
        assert_eq!(
            second.kind,
            ApiRequestKind::Contains {
                uris: vec![track(4)]
            }
        );
        responses
            .send(ApiResponse {
                id: first.id,
                result: Ok(ApiData::Saved(vec![(track(2), true), (track(3), false)])),
            })
            .await
            .unwrap();
        let state = h.wait_for(|s| s.library.saved.len() == 3).await;
        assert_eq!(state.library.saved.get(&track(3)), Some(&false));

        // A failed save is reported.
        responses
            .send(ApiResponse {
                id: save.id,
                result: Err(crate::ApiFailure {
                    message: "could not save".into(),
                    ..Default::default()
                }),
            })
            .await
            .unwrap();
        let state = h.wait_for(|s| s.last_error.is_some()).await;
        assert_eq!(state.last_error.as_deref(), Some("could not save"));
    }

    #[tokio::test]
    async fn playlist_edits_show_at_once_and_refresh_what_they_changed() {
        let (mut h, mut requests, responses) = spawn_with_api();
        let uri = "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M";
        h.handle
            .send(AppCommand::OpenCollection { uri: uri.into() })
            .await;
        let open = next_request(&mut requests).await;
        let playlist = |uris: &[&str]| crate::Collection {
            uri: uri.into(),
            kind: EntityKind::Playlist,
            items: uris.iter().map(|u| item(u)).collect(),
            ..Default::default()
        };
        responses
            .send(ApiResponse {
                id: open.id,
                result: Ok(ApiData::Collection(playlist(&["a", "b", "c"]))),
            })
            .await
            .unwrap();
        h.wait_for(|s| s.library.collection.ready().is_some()).await;
        let order = |s: &AppState| -> Vec<String> {
            s.library
                .collection
                .ready()
                .map(|c| c.items.iter().map(|i| i.uri.clone()).collect())
                .unwrap_or_default()
        };

        // Moving the first entry to the end shows before the server answers.
        h.handle
            .send(AppCommand::MovePlaylistItem {
                playlist_uri: uri.into(),
                from: 0,
                to: 2,
            })
            .await;
        let moved = next_request(&mut requests).await;
        assert_eq!(
            moved.kind,
            ApiRequestKind::MovePlaylistItem {
                playlist: uri.into(),
                from: 0,
                to: 2
            }
        );
        let state = h.wait_for(|s| order(s) == ["b", "c", "a"]).await;
        assert_eq!(order(&state), ["b", "c", "a"]);

        // So does a removal. Its answer re-reads the open playlist.
        h.handle
            .send(AppCommand::RemoveFromPlaylist {
                playlist_uri: uri.into(),
                uris: vec!["c".into()],
            })
            .await;
        let removed = next_request(&mut requests).await;
        h.wait_for(|s| order(s) == ["b", "a"]).await;
        responses
            .send(ApiResponse {
                id: removed.id,
                result: Ok(ApiData::Changed {
                    playlist: Some(uri.into()),
                    playlists: false,
                }),
            })
            .await
            .unwrap();
        let refresh = next_request(&mut requests).await;
        assert_eq!(
            refresh.kind,
            ApiRequestKind::Collection {
                uri: uri.into(),
                offset: 0
            }
        );
        // The list stays on screen while the fresh copy is on its way.
        assert!(h.handle.snapshot().library.collection.ready().is_some());

        // Creating a playlist re-reads the list of playlists; a blank name
        // is refused without a request.
        h.handle
            .send(AppCommand::CreatePlaylist { name: "  ".into() })
            .await;
        h.wait_for(|s| s.last_error.is_some()).await;
        h.handle
            .send(AppCommand::CreatePlaylist {
                name: " Mix ".into(),
            })
            .await;
        let create = next_request(&mut requests).await;
        assert_eq!(
            create.kind,
            ApiRequestKind::CreatePlaylist { name: "Mix".into() }
        );
        responses
            .send(ApiResponse {
                id: create.id,
                result: Ok(ApiData::Changed {
                    playlist: None,
                    playlists: true,
                }),
            })
            .await
            .unwrap();
        assert_eq!(
            next_request(&mut requests).await.kind,
            ApiRequestKind::Playlists
        );
    }

    #[tokio::test]
    async fn previous_goes_to_the_track_before_in_one_press() {
        use crate::model::{Queue, QueueItem};
        let mut h = spawn();
        // Playing at 24 s (the test clock is pinned at 5 000 ms).
        h.seed_playing().await;
        let quiet = |h: &mut Harness| {
            std::thread::sleep(Duration::from_millis(30));
            h.player.try_recv().is_err()
        };

        // Nothing before this track: one skip, which restarts it.
        h.handle.send(AppCommand::Previous).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::SkipPrev);
        assert!(quiet(&mut h));

        // With a track before it: the skip restarts, and once the engine
        // reports the restart a second skip goes back.
        let before = Queue {
            previous: vec![QueueItem {
                track: Track {
                    uri: "spotify:track:before".into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            upcoming: Vec::new(),
        };
        h.events
            .send(PlayerEvent::QueueChanged(before))
            .await
            .unwrap();
        h.wait_for(|s| !s.queue.previous.is_empty()).await;
        h.handle.send(AppCommand::Previous).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::SkipPrev);
        // An impatient second press does not skip twice.
        h.handle.send(AppCommand::Previous).await;
        assert!(quiet(&mut h));
        let restarted = PositionAnchor {
            position_ms: 0,
            timestamp_ms: 5_000,
            speed: 1.0,
        };
        h.events
            .send(PlayerEvent::PositionSync(restarted))
            .await
            .unwrap();
        assert_eq!(h.next_player_command().await, PlayerCommand::SkipPrev);

        // Now at the start: one skip is enough, and a later position report
        // does not add another.
        h.handle.send(AppCommand::Previous).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::SkipPrev);
        h.events
            .send(PlayerEvent::PositionSync(restarted))
            .await
            .unwrap();
        assert!(quiet(&mut h));
    }

    #[tokio::test]
    async fn a_step_back_is_given_up_when_the_track_changes_first() {
        use crate::model::{Queue, QueueItem};
        let mut h = spawn();
        h.seed_playing().await;
        h.events
            .send(PlayerEvent::QueueChanged(Queue {
                previous: vec![QueueItem::default()],
                upcoming: Vec::new(),
            }))
            .await
            .unwrap();
        h.wait_for(|s| !s.queue.previous.is_empty()).await;
        h.handle.send(AppCommand::Previous).await;
        assert_eq!(h.next_player_command().await, PlayerCommand::SkipPrev);
        // The engine went somewhere else by itself.
        h.events
            .send(PlayerEvent::TrackChanged(Box::new(Track {
                uri: "spotify:track:other".into(),
                ..Default::default()
            })))
            .await
            .unwrap();
        // The track change asks for the queue, as always, and nothing more.
        assert_eq!(
            h.next_player_command().await,
            PlayerCommand::GetQueue { limit: 0 }
        );
        h.events
            .send(PlayerEvent::PositionSync(PositionAnchor {
                position_ms: 0,
                timestamp_ms: 5_000,
                speed: 1.0,
            }))
            .await
            .unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(h.player.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_failure_reports_the_session_and_the_quota() {
        let (mut h, mut requests, responses) = spawn_with_api();
        h.handle.send(AppCommand::LoadPlaylists).await;
        let request = next_request(&mut requests).await;
        assert_eq!(request.kind, ApiRequestKind::Playlists);
        h.wait_for(|s| s.library.playlists.is_loading()).await;
        responses
            .send(ApiResponse {
                id: request.id,
                result: Err(crate::ApiFailure {
                    message: "quota".into(),
                    auth: Some(AuthState::NeedsReauth),
                    quota_retry_after_secs: Some(30),
                }),
            })
            .await
            .unwrap();
        let state = h
            .wait_for(|s| matches!(s.library.playlists, Load::Failed(_)))
            .await;
        assert_eq!(state.library.playlists, Load::Failed("quota".into()));
        assert_eq!(state.auth, AuthState::NeedsReauth);
        // The test clock is pinned at 5_000 ms.
        assert_eq!(state.library.quota_until_ms, Some(35_000));
    }
}
