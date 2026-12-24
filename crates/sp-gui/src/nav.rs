//! Where the window is, where it has been, and what every part of it is
//! handed while drawing.

use sp_core::{AppCommand, AppState, Config, LIKED_SONGS_URI};

use crate::images::Images;
use crate::pages::{collection, devices, home, lyrics, queue, search, settings};
use crate::{now_playing, player, sidebar};

/// A place the main area can show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Home,
    /// A playlist, album, artist or show by URI, or [`LIKED_SONGS_URI`].
    Collection(String),
    Search,
    Queue,
    Lyrics,
    Devices,
    Settings,
}

/// What the window remembers between frames that is not in [`AppState`].
/// Each part of the window keeps its own state in its own field.
#[derive(Debug)]
pub struct View {
    pub route: Route,
    pub back: Vec<Route>,
    pub forward: Vec<Route>,
    /// The right-hand Now Playing panel is open.
    pub show_now_playing: bool,
    /// The full-window Now Playing view covers the main area.
    pub fullscreen: bool,
    /// The window is shrunk to the mini player.
    pub mini: bool,
    /// The window size to go back to from the mini player; set while the
    /// mini player is what the window was last resized for.
    pub before_mini: Option<eframe::egui::Vec2>,
    /// A start-up problem worth keeping on screen (e.g. no client id).
    pub notice: Option<String>,
    pub home: home::State,
    pub collection: collection::State,
    pub search: search::State,
    pub queue: queue::State,
    pub lyrics: lyrics::State,
    pub devices: devices::State,
    pub settings: settings::State,
    pub sidebar: sidebar::State,
    pub player: player::State,
    pub now_playing: now_playing::State,
}

impl Default for View {
    fn default() -> Self {
        Self {
            route: Route::Home,
            back: Vec::new(),
            forward: Vec::new(),
            show_now_playing: true,
            fullscreen: false,
            mini: false,
            before_mini: None,
            notice: None,
            home: Default::default(),
            collection: Default::default(),
            search: Default::default(),
            queue: Default::default(),
            lyrics: Default::default(),
            devices: Default::default(),
            settings: Default::default(),
            sidebar: Default::default(),
            player: Default::default(),
            now_playing: Default::default(),
        }
    }
}

/// History kept for the back button.
const HISTORY: usize = 50;

impl View {
    /// What arriving at a route asks the core for.
    fn enter(&mut self, out: &mut Vec<AppCommand>) {
        self.fullscreen = false;
        match &self.route {
            Route::Home => out.push(AppCommand::LoadHome),
            Route::Collection(uri) if uri == LIKED_SONGS_URI => {
                out.push(AppCommand::OpenLikedSongs);
            }
            Route::Collection(uri) => out.push(AppCommand::OpenCollection { uri: uri.clone() }),
            Route::Devices => out.push(AppCommand::LoadDevices),
            // From here on the core keeps the lyrics in step with the track.
            Route::Lyrics => out.push(AppCommand::LoadLyrics),
            Route::Search | Route::Queue | Route::Settings => {}
        }
    }

    /// Goes to `route`, remembering where we were. Going where we already
    /// are does nothing.
    pub fn go(&mut self, route: Route, out: &mut Vec<AppCommand>) {
        if route == self.route {
            self.fullscreen = false;
            return;
        }
        let previous = std::mem::replace(&mut self.route, route);
        self.back.push(previous);
        if self.back.len() > HISTORY {
            self.back.remove(0);
        }
        self.forward.clear();
        self.enter(out);
    }

    /// Opens a playlist, album, artist or show.
    pub fn open(&mut self, uri: &str, out: &mut Vec<AppCommand>) {
        self.go(Route::Collection(uri.to_string()), out);
    }

    pub fn open_liked(&mut self, out: &mut Vec<AppCommand>) {
        self.go(Route::Collection(LIKED_SONGS_URI.to_string()), out);
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn go_back(&mut self, out: &mut Vec<AppCommand>) {
        if let Some(route) = self.back.pop() {
            self.forward.push(std::mem::replace(&mut self.route, route));
            self.enter(out);
        }
    }

    pub fn go_forward(&mut self, out: &mut Vec<AppCommand>) {
        if let Some(route) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.route, route));
            self.enter(out);
        }
    }
}

/// What every part of the window gets while it draws: the state to show, the
/// pictures, and where to put the intents the user's input stands for.
pub struct Cx<'a> {
    pub state: &'a AppState,
    pub images: &'a mut Images,
    pub out: &'a mut Vec<AppCommand>,
    /// Wall clock in Unix milliseconds, for the playback position.
    pub now_ms: u64,
    /// The configuration as last loaded or edited.
    pub config: &'a mut Config,
    /// Set to have `config` written to disk after this frame.
    pub save_config: &'a mut bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_goes_back_and_forward_and_asks_for_what_each_place_needs() {
        let mut view = View::default();
        let mut out = Vec::new();
        view.open("spotify:album:a", &mut out);
        view.open_liked(&mut out);
        view.go(Route::Devices, &mut out);
        assert_eq!(
            out,
            vec![
                AppCommand::OpenCollection {
                    uri: "spotify:album:a".into()
                },
                AppCommand::OpenLikedSongs,
                AppCommand::LoadDevices,
            ]
        );
        // Going where we are is not a step.
        out.clear();
        view.go(Route::Devices, &mut out);
        assert!(out.is_empty());

        view.go_back(&mut out);
        view.go_back(&mut out);
        assert_eq!(view.route, Route::Collection("spotify:album:a".into()));
        assert_eq!(
            out,
            vec![
                AppCommand::OpenLikedSongs,
                AppCommand::OpenCollection {
                    uri: "spotify:album:a".into()
                },
            ]
        );
        assert!(view.can_go_forward());
        view.go_forward(&mut out);
        assert_eq!(view.route, Route::Collection(LIKED_SONGS_URI.into()));
        // A new destination forgets the way forward.
        view.go(Route::Queue, &mut out);
        assert!(!view.can_go_forward());
        view.go_back(&mut out);
        view.go_back(&mut out);
        view.go_back(&mut out);
        assert_eq!(view.route, Route::Home);
        assert!(!view.can_go_back());
    }
}
