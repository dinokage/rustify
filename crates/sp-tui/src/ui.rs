//! View state and key handling. Nothing here knows how playback or the Web
//! API work: a key becomes [`AppCommand`]s for the core and changes to what
//! this view shows (focus, selection, the search prompt).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use sp_core::{AppCommand, AppState, EntityKind, MediaItem, SearchResults};

const SEEK_STEP_MS: i64 = 5_000;
const VOLUME_STEP: i16 = 5;
const PAGE_STEP: isize = 10;
/// Ask for the next page when the selection is this close to the end.
const LOAD_MORE_MARGIN: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Playlists,
    Main,
    Queue,
}

/// What the middle pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainView {
    Search,
    Collection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Typing a search query in the footer.
    SearchInput,
}

#[derive(Debug)]
pub struct Ui {
    pub focus: Pane,
    pub main: MainView,
    pub mode: Mode,
    pub input: String,
    pub playlists_sel: usize,
    pub search_sel: usize,
    pub collection_sel: usize,
    pub queue_sel: usize,
    /// First visible row of each list, kept between frames by the renderer.
    pub offsets: Offsets,
    pub help: bool,
    pub quit: bool,
    /// A start-up problem worth keeping on screen (e.g. no client id).
    pub notice: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Offsets {
    pub playlists: usize,
    pub search: usize,
    pub collection: usize,
    pub queue: usize,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            focus: Pane::Playlists,
            main: MainView::Search,
            mode: Mode::Normal,
            input: String::new(),
            playlists_sel: 0,
            search_sel: 0,
            collection_sel: 0,
            queue_sel: 0,
            offsets: Offsets::default(),
            help: false,
            quit: false,
            notice: None,
        }
    }
}

/// Search results in display order, without the section headings.
pub fn search_items(results: &SearchResults) -> Vec<&MediaItem> {
    results
        .tracks
        .iter()
        .chain(&results.albums)
        .chain(&results.artists)
        .chain(&results.playlists)
        .collect()
}

/// The selected row: its URI and what kind of thing it is.
struct Selected {
    uri: String,
    kind: EntityKind,
}

impl Ui {
    fn len(&self, state: &AppState) -> usize {
        let library = &state.library;
        match (self.focus, self.main) {
            (Pane::Playlists, _) => library.playlists.ready().map_or(0, Vec::len),
            (Pane::Queue, _) => state.queue.upcoming.len(),
            (Pane::Main, MainView::Search) => {
                library.search.ready().map_or(0, |r| search_items(r).len())
            }
            (Pane::Main, MainView::Collection) => {
                library.collection.ready().map_or(0, |c| c.items.len())
            }
        }
    }

    fn selection_mut(&mut self) -> &mut usize {
        match (self.focus, self.main) {
            (Pane::Playlists, _) => &mut self.playlists_sel,
            (Pane::Queue, _) => &mut self.queue_sel,
            (Pane::Main, MainView::Search) => &mut self.search_sel,
            (Pane::Main, MainView::Collection) => &mut self.collection_sel,
        }
    }

    /// Keeps every selection inside its list; lists shrink under us.
    pub fn clamp(&mut self, state: &AppState) {
        let library = &state.library;
        let last = |len: usize| len.saturating_sub(1);
        self.playlists_sel = self
            .playlists_sel
            .min(last(library.playlists.ready().map_or(0, Vec::len)));
        self.search_sel = self.search_sel.min(last(
            library.search.ready().map_or(0, |r| search_items(r).len()),
        ));
        self.collection_sel = self.collection_sel.min(last(
            library.collection.ready().map_or(0, |c| c.items.len()),
        ));
        self.queue_sel = self.queue_sel.min(last(state.queue.upcoming.len()));
    }

    fn selected(&self, state: &AppState) -> Option<Selected> {
        let library = &state.library;
        let from = |item: &MediaItem| Selected {
            uri: item.uri.clone(),
            kind: item.kind,
        };
        match (self.focus, self.main) {
            (Pane::Playlists, _) => library.playlists.ready()?.get(self.playlists_sel).map(from),
            (Pane::Queue, _) => state.queue.upcoming.get(self.queue_sel).map(|q| Selected {
                uri: q.track.uri.clone(),
                kind: q.track.kind,
            }),
            (Pane::Main, MainView::Search) => search_items(library.search.ready()?)
                .get(self.search_sel)
                .map(|item| from(item)),
            (Pane::Main, MainView::Collection) => library
                .collection
                .ready()?
                .items
                .get(self.collection_sel)
                .map(from),
        }
    }

    fn move_to(&mut self, target: isize, state: &AppState, out: &mut Vec<AppCommand>) {
        let len = self.len(state);
        let last = len.saturating_sub(1);
        let clamped = usize::try_from(target.max(0)).unwrap_or(0).min(last);
        *self.selection_mut() = clamped;
        if (self.focus, self.main) == (Pane::Main, MainView::Collection)
            && clamped + LOAD_MORE_MARGIN >= len
            && state
                .library
                .collection
                .ready()
                .is_some_and(|c| c.next_offset.is_some() && !c.loading_more)
        {
            out.push(AppCommand::LoadMoreCollection);
        }
    }

    fn move_by(&mut self, delta: isize, state: &AppState, out: &mut Vec<AppCommand>) {
        let current = isize::try_from(*self.selection_mut()).unwrap_or(isize::MAX);
        self.move_to(current.saturating_add(delta), state, out);
    }

    fn open(&mut self, uri: String, out: &mut Vec<AppCommand>) {
        out.push(AppCommand::OpenCollection { uri });
        self.main = MainView::Collection;
        self.focus = Pane::Main;
        self.collection_sel = 0;
        self.offsets.collection = 0;
    }

    /// Handles one key press and returns the intents to send to the core.
    pub fn on_key(&mut self, key: KeyEvent, state: &AppState) -> Vec<AppCommand> {
        let mut out = Vec::new();
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return out;
        }
        if self.mode == Mode::SearchInput {
            self.on_search_key(key, &mut out);
            return out;
        }
        if self.help {
            // Any key closes the help.
            self.help = false;
            return out;
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('/') => {
                self.mode = Mode::SearchInput;
                self.input.clear();
            }
            KeyCode::Tab => {
                self.focus = match self.focus {
                    Pane::Playlists => Pane::Main,
                    Pane::Main => Pane::Queue,
                    Pane::Queue => Pane::Playlists,
                }
            }
            KeyCode::BackTab => {
                self.focus = match self.focus {
                    Pane::Playlists => Pane::Queue,
                    Pane::Main => Pane::Playlists,
                    Pane::Queue => Pane::Main,
                }
            }
            KeyCode::Char('1') => self.focus = Pane::Playlists,
            KeyCode::Char('2') => self.focus = Pane::Main,
            KeyCode::Char('3') => self.focus = Pane::Queue,
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1, state, &mut out),
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1, state, &mut out),
            KeyCode::PageDown => self.move_by(PAGE_STEP, state, &mut out),
            KeyCode::PageUp => self.move_by(-PAGE_STEP, state, &mut out),
            KeyCode::Home | KeyCode::Char('g') => self.move_to(0, state, &mut out),
            KeyCode::End | KeyCode::Char('G') => self.move_to(isize::MAX, state, &mut out),
            KeyCode::Enter => {
                if let Some(selected) = self.selected(state) {
                    match selected.kind {
                        EntityKind::Playlist | EntityKind::Album | EntityKind::Artist => {
                            self.open(selected.uri, &mut out);
                        }
                        _ => out.push(AppCommand::Play { uri: selected.uri }),
                    }
                }
            }
            KeyCode::Char('p') => {
                if let Some(selected) = self.selected(state) {
                    out.push(AppCommand::Play { uri: selected.uri });
                }
            }
            KeyCode::Char('P') => {
                if let Some(collection) = state.library.collection.ready() {
                    out.push(AppCommand::Play {
                        uri: collection.uri.clone(),
                    });
                }
            }
            KeyCode::Char('a') => {
                if let Some(selected) = self.selected(state) {
                    out.push(AppCommand::AddToQueue { uri: selected.uri });
                }
            }
            KeyCode::Backspace => {
                self.main = match self.main {
                    MainView::Search => MainView::Collection,
                    MainView::Collection => MainView::Search,
                };
                self.focus = Pane::Main;
            }
            KeyCode::Esc => out.push(AppCommand::ClearError),
            KeyCode::Char(' ') => out.push(AppCommand::TogglePlayPause),
            KeyCode::Char('n') | KeyCode::Char('>') => out.push(AppCommand::Next),
            KeyCode::Char('b') | KeyCode::Char('<') => out.push(AppCommand::Previous),
            KeyCode::Right => out.push(AppCommand::SeekRelative {
                delta_ms: SEEK_STEP_MS,
            }),
            KeyCode::Left => out.push(AppCommand::SeekRelative {
                delta_ms: -SEEK_STEP_MS,
            }),
            KeyCode::Char('+') | KeyCode::Char('=') => {
                out.push(AppCommand::AdjustVolume { delta: VOLUME_STEP });
            }
            KeyCode::Char('-') => out.push(AppCommand::AdjustVolume {
                delta: -VOLUME_STEP,
            }),
            KeyCode::Char('s') => out.push(AppCommand::ToggleShuffle),
            KeyCode::Char('r') => out.push(AppCommand::CycleRepeat),
            KeyCode::Char('d') => out.push(AppCommand::Activate),
            KeyCode::Char('R') => out.push(AppCommand::LoadPlaylists),
            _ => {}
        }
        out
    }

    fn on_search_key(&mut self, key: KeyEvent, out: &mut Vec<AppCommand>) {
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                if !self.input.trim().is_empty() {
                    out.push(AppCommand::Search {
                        query: self.input.clone(),
                    });
                    self.main = MainView::Search;
                    self.focus = Pane::Main;
                    self.search_sel = 0;
                    self.offsets.search = 0;
                }
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.input.push(c);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use sp_core::{Collection, Load, QueueItem, Track};

    use super::*;

    pub(crate) fn item(kind: EntityKind, id: &str) -> MediaItem {
        MediaItem {
            uri: format!("spotify:{}:{id}", kind.as_str()),
            kind,
            name: format!("{} {id}", kind.as_str()),
            detail: "someone".into(),
            duration_ms: Some(61_000),
        }
    }

    /// A state with two playlists, a search result of every kind, an open
    /// playlist with more pages, and two queued tracks.
    pub(crate) fn sample_state() -> AppState {
        let mut state = AppState::default();
        state.library.playlists = Load::Ready(vec![
            item(EntityKind::Playlist, "p1"),
            item(EntityKind::Playlist, "p2"),
        ]);
        state.library.search_query = "q".into();
        state.library.search = Load::Ready(SearchResults {
            tracks: vec![item(EntityKind::Track, "t1"), item(EntityKind::Track, "t2")],
            albums: vec![item(EntityKind::Album, "al")],
            artists: vec![item(EntityKind::Artist, "ar")],
            playlists: vec![item(EntityKind::Playlist, "pl")],
        });
        state.library.collection = Load::Ready(Collection {
            uri: "spotify:playlist:open".into(),
            kind: EntityKind::Playlist,
            name: "Open playlist".into(),
            items: (0..8)
                .map(|i| item(EntityKind::Track, &format!("c{i}")))
                .collect(),
            total: Some(30),
            next_offset: Some(8),
            ..Default::default()
        });
        state.queue.upcoming = (0..2)
            .map(|i| QueueItem {
                track: Track {
                    uri: format!("spotify:track:q{i}"),
                    kind: EntityKind::Track,
                    name: Some(format!("queued {i}")),
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect();
        state
    }

    fn press(ui: &mut Ui, state: &AppState, code: KeyCode) -> Vec<AppCommand> {
        ui.on_key(KeyEvent::new(code, KeyModifiers::NONE), state)
    }

    #[test]
    fn playback_keys_become_intents() {
        let state = sample_state();
        let mut ui = Ui::default();
        for (key, expected) in [
            (KeyCode::Char(' '), AppCommand::TogglePlayPause),
            (KeyCode::Char('n'), AppCommand::Next),
            (KeyCode::Char('b'), AppCommand::Previous),
            (KeyCode::Right, AppCommand::SeekRelative { delta_ms: 5_000 }),
            (KeyCode::Left, AppCommand::SeekRelative { delta_ms: -5_000 }),
            (KeyCode::Char('+'), AppCommand::AdjustVolume { delta: 5 }),
            (KeyCode::Char('-'), AppCommand::AdjustVolume { delta: -5 }),
            (KeyCode::Char('s'), AppCommand::ToggleShuffle),
            (KeyCode::Char('r'), AppCommand::CycleRepeat),
            (KeyCode::Char('R'), AppCommand::LoadPlaylists),
        ] {
            assert_eq!(press(&mut ui, &state, key), vec![expected]);
        }
        assert!(!ui.quit);
        press(&mut ui, &state, KeyCode::Char('q'));
        assert!(ui.quit);
    }

    #[test]
    fn enter_opens_containers_and_plays_tracks() {
        let state = sample_state();
        let mut ui = Ui::default();
        // Playlists pane: the second playlist opens in the main pane.
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::OpenCollection {
                uri: "spotify:playlist:p2".into()
            }]
        );
        assert_eq!((ui.focus, ui.main), (Pane::Main, MainView::Collection));

        // A track in the open collection plays; `a` queues it; `P` plays the
        // whole collection.
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::Play {
                uri: "spotify:track:c0".into()
            }]
        );
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('a')),
            vec![AppCommand::AddToQueue {
                uri: "spotify:track:c0".into()
            }]
        );
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('P')),
            vec![AppCommand::Play {
                uri: "spotify:playlist:open".into()
            }]
        );

        // Backspace flips to the search results; the album there opens, and
        // `p` plays it as a whole instead.
        press(&mut ui, &state, KeyCode::Backspace);
        assert_eq!(ui.main, MainView::Search);
        press(&mut ui, &state, KeyCode::Down);
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('p')),
            vec![AppCommand::Play {
                uri: "spotify:album:al".into()
            }]
        );
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::OpenCollection {
                uri: "spotify:album:al".into()
            }]
        );

        // Queue pane.
        press(&mut ui, &state, KeyCode::Char('3'));
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::Play {
                uri: "spotify:track:q1".into()
            }]
        );
    }

    #[test]
    fn moving_stays_in_bounds_and_asks_for_the_next_page_near_the_end() {
        let state = sample_state();
        let mut ui = Ui {
            focus: Pane::Main,
            main: MainView::Collection,
            ..Ui::default()
        };
        assert!(press(&mut ui, &state, KeyCode::Up).is_empty());
        assert_eq!(ui.collection_sel, 0);
        assert!(press(&mut ui, &state, KeyCode::Down).is_empty());
        assert!(press(&mut ui, &state, KeyCode::Down).is_empty());
        // Row 3 of 8 is within five rows of the end.
        assert_eq!(
            press(&mut ui, &state, KeyCode::Down),
            vec![AppCommand::LoadMoreCollection]
        );
        press(&mut ui, &state, KeyCode::Char('G'));
        assert_eq!(ui.collection_sel, 7);
        press(&mut ui, &state, KeyCode::PageDown);
        assert_eq!(ui.collection_sel, 7);
        press(&mut ui, &state, KeyCode::Char('g'));
        assert_eq!(ui.collection_sel, 0);

        // A list that shrank pulls the selection back in.
        ui.collection_sel = 99;
        ui.queue_sel = 99;
        ui.clamp(&state);
        assert_eq!((ui.collection_sel, ui.queue_sel), (7, 1));
        ui.clamp(&AppState::default());
        assert_eq!((ui.collection_sel, ui.queue_sel), (0, 0));
    }

    #[test]
    fn the_search_prompt_takes_text_until_enter_or_escape() {
        let state = sample_state();
        let mut ui = Ui::default();
        press(&mut ui, &state, KeyCode::Char('/'));
        assert_eq!(ui.mode, Mode::SearchInput);
        // Keys that are commands elsewhere are text here.
        for c in ['q', ' ', 'x', 'y'] {
            assert!(press(&mut ui, &state, KeyCode::Char(c)).is_empty());
        }
        press(&mut ui, &state, KeyCode::Backspace);
        assert_eq!(ui.input, "q x");
        assert!(!ui.quit);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::Search {
                query: "q x".into()
            }]
        );
        assert_eq!(
            (ui.mode, ui.focus, ui.main),
            (Mode::Normal, Pane::Main, MainView::Search)
        );

        press(&mut ui, &state, KeyCode::Char('/'));
        press(&mut ui, &state, KeyCode::Char('z'));
        assert!(press(&mut ui, &state, KeyCode::Esc).is_empty());
        assert_eq!(ui.mode, Mode::Normal);
        // An empty query sends nothing.
        press(&mut ui, &state, KeyCode::Char('/'));
        assert!(press(&mut ui, &state, KeyCode::Enter).is_empty());

        // Ctrl-C quits even from the prompt.
        press(&mut ui, &state, KeyCode::Char('/'));
        ui.on_key(
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            &state,
        );
        assert!(ui.quit);
    }
}
