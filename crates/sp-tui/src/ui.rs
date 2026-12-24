//! View state, key handling and mouse handling. Nothing here knows how
//! playback or the Web API work: input becomes [`AppCommand`]s for the core
//! and changes to what this view shows (tab, focus, selection, the prompt).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use sp_core::{AppCommand, AppState, EntityKind, MediaItem, SearchResults};

const SEEK_STEP_MS: i64 = 5_000;
const VOLUME_STEP: i16 = 5;
const PAGE_STEP: isize = 10;
const WHEEL_STEP: isize = 3;
/// Ask for the next page when the selection is this close to the end.
const LOAD_MORE_MARGIN: usize = 5;
/// Two presses on the same thing within this time are a double click.
const DOUBLE_CLICK_MS: u64 = 450;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Library,
    Search,
    Queue,
    Lyrics,
    Devices,
}

impl Tab {
    pub const ALL: [Tab; 5] = [
        Tab::Library,
        Tab::Search,
        Tab::Queue,
        Tab::Lyrics,
        Tab::Devices,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Library => "Library",
            Tab::Search => "Search",
            Tab::Queue => "Queue",
            Tab::Lyrics => "Lyrics",
            Tab::Devices => "Devices",
        }
    }
}

/// Which list the movement keys act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Typing a search query.
    SearchInput,
}

/// What a region of the screen does when the mouse is used on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Tab(Tab),
    /// A row of the sidebar.
    Sidebar(usize),
    /// A sidebar section heading: folds the section away or brings it back.
    Section(SideKind),
    /// An entry of the main list.
    Row(usize),
    /// The "add to queue" mark of a main-list entry.
    AddRow(usize),
    /// Empty space of a list: only the wheel does something there.
    SidebarArea,
    MainArea,
    PlayOpen,
    QueueOpen,
    Shuffle,
    Repeat,
    Previous,
    Toggle,
    Next,
    Seek,
    Volume,
    SearchField,
    Help,
    Compact,
}

/// A clickable rectangle, recorded by the renderer for the frame on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub rect: Rect,
    pub hit: Hit,
}

/// One cell of the cover: a quadrant block character in two colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverCell {
    pub glyph: char,
    pub foreground: [u8; 3],
    pub background: [u8; 3],
}

/// The playing track's cover, reduced to coloured cells in two sizes (see
/// `cover::LARGE` and `cover::SMALL`); the view draws the one that fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub url: String,
    pub large: Vec<Vec<CoverCell>>,
    pub small: Vec<Vec<CoverCell>>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Offsets {
    pub sidebar: usize,
    pub library: usize,
    pub search: usize,
    pub queue: usize,
    pub devices: usize,
}

#[derive(Debug)]
pub struct Ui {
    pub tab: Tab,
    /// The tab `Backspace` returns to.
    pub previous_tab: Tab,
    pub focus: Focus,
    pub mode: Mode,
    pub input: String,
    pub sidebar_sel: usize,
    pub library_sel: usize,
    pub search_sel: usize,
    pub queue_sel: usize,
    pub devices_sel: usize,
    /// Top line of unsynced lyrics; synced ones follow the music.
    pub lyrics_sel: usize,
    /// First visible entry of each list, kept between frames by the renderer.
    pub offsets: Offsets,
    /// One line per track instead of two.
    pub compact: bool,
    pub help: bool,
    pub quit: bool,
    /// A start-up problem worth keeping on screen (e.g. no client id).
    pub notice: Option<String>,
    pub cover: Option<Cover>,
    /// Sidebar sections that are folded away.
    pub collapsed: Vec<SideKind>,
    /// Clickable regions of the frame on screen; later entries are on top.
    pub regions: Vec<Region>,
    /// Position the scrubber is being dragged to, until the button is released.
    pub scrub_ms: Option<u64>,
    /// The last press and when, to recognise a double click.
    pub last_click: Option<(Hit, u64)>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            tab: Tab::Library,
            previous_tab: Tab::Library,
            focus: Focus::Sidebar,
            mode: Mode::Normal,
            input: String::new(),
            sidebar_sel: 0,
            library_sel: 0,
            search_sel: 0,
            queue_sel: 0,
            devices_sel: 0,
            lyrics_sel: 0,
            offsets: Offsets::default(),
            compact: false,
            help: false,
            quit: false,
            notice: None,
            cover: None,
            collapsed: Vec::new(),
            regions: Vec::new(),
            scrub_ms: None,
            last_click: None,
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

/// One row of the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideKind {
    LikedSongs,
    Playlist,
    Album,
    Artist,
}

pub struct SideItem<'a> {
    pub kind: SideKind,
    /// ~None~ for the liked songs, which have no URI.
    pub uri: Option<&'a str>,
}

/// The sections of the sidebar that can be folded away, with what they hold.
fn loaded(load: &sp_core::Load<Vec<MediaItem>>) -> &[MediaItem] {
    load.ready().map_or(&[], Vec::as_slice)
}

pub fn sections(state: &AppState) -> [(SideKind, &[MediaItem]); 3] {
    let library = &state.library;
    [
        (SideKind::Playlist, loaded(&library.playlists)),
        (SideKind::Album, loaded(&library.albums)),
        (SideKind::Artist, loaded(&library.artists)),
    ]
}

/// The selectable rows of the sidebar in display order: liked songs, then
/// the playlists, saved albums and followed artists whose section is not in
/// `collapsed`. Lists that have not loaded contribute nothing.
pub fn sidebar_items<'a>(state: &'a AppState, collapsed: &[SideKind]) -> Vec<SideItem<'a>> {
    let mut items = vec![SideItem {
        kind: SideKind::LikedSongs,
        uri: None,
    }];
    for (kind, list) in sections(state) {
        if collapsed.contains(&kind) {
            continue;
        }
        items.extend(list.iter().map(|item| SideItem {
            kind,
            uri: Some(item.uri.as_str()),
        }));
    }
    items
}

/// What activating an entry of the main list means.
enum Entry {
    Media { uri: String, kind: EntityKind },
    Device { id: Option<String> },
    Lyric { time_ms: Option<u64> },
}

fn ratio(rect: Rect, column: u16) -> f64 {
    if rect.width <= 1 {
        return 0.0;
    }
    let offset = column.saturating_sub(rect.x).min(rect.width - 1);
    f64::from(offset) / f64::from(rect.width - 1)
}

impl Ui {
    fn sidebar_len(&self, state: &AppState) -> usize {
        sidebar_items(state, &self.collapsed).len()
    }

    /// Folds a sidebar section away or brings it back. The selection moves
    /// to the row above a section that is folded from under it.
    pub fn toggle_section(&mut self, kind: SideKind, state: &AppState) {
        if let Some(at) = self.collapsed.iter().position(|k| *k == kind) {
            self.collapsed.remove(at);
            return;
        }
        let items = sidebar_items(state, &self.collapsed);
        let first = items.iter().position(|item| item.kind == kind);
        let selected = items.get(self.sidebar_sel).map(|item| item.kind);
        if let Some(first) = first {
            if selected == Some(kind) {
                self.sidebar_sel = first.saturating_sub(1);
            } else if self.sidebar_sel > first {
                // Rows below the folded section move up by its length.
                let length = items.iter().filter(|item| item.kind == kind).count();
                self.sidebar_sel -= length;
            }
        }
        self.collapsed.push(kind);
        self.offsets.sidebar = 0;
    }

    fn main_len(&self, state: &AppState) -> usize {
        let library = &state.library;
        match self.tab {
            Tab::Library => library.collection.ready().map_or(0, |c| c.items.len()),
            Tab::Search => library.search.ready().map_or(0, |r| search_items(r).len()),
            Tab::Queue => state.queue.upcoming.len(),
            Tab::Devices => library.devices.ready().map_or(0, Vec::len),
            Tab::Lyrics => library.lyrics.ready().map_or(0, |l| l.lines.len()),
        }
    }

    pub fn main_sel(&self) -> usize {
        match self.tab {
            Tab::Library => self.library_sel,
            Tab::Search => self.search_sel,
            Tab::Queue => self.queue_sel,
            Tab::Devices => self.devices_sel,
            Tab::Lyrics => self.lyrics_sel,
        }
    }

    fn main_sel_mut(&mut self) -> &mut usize {
        match self.tab {
            Tab::Library => &mut self.library_sel,
            Tab::Search => &mut self.search_sel,
            Tab::Queue => &mut self.queue_sel,
            Tab::Devices => &mut self.devices_sel,
            Tab::Lyrics => &mut self.lyrics_sel,
        }
    }

    /// Keeps every selection inside its list; lists shrink under us.
    pub fn clamp(&mut self, state: &AppState) {
        let library = &state.library;
        let last = |len: usize| len.saturating_sub(1);
        self.sidebar_sel = self.sidebar_sel.min(last(self.sidebar_len(state)));
        self.library_sel = self.library_sel.min(last(
            library.collection.ready().map_or(0, |c| c.items.len()),
        ));
        self.search_sel = self.search_sel.min(last(
            library.search.ready().map_or(0, |r| search_items(r).len()),
        ));
        self.queue_sel = self.queue_sel.min(last(state.queue.upcoming.len()));
        self.devices_sel = self
            .devices_sel
            .min(last(library.devices.ready().map_or(0, Vec::len)));
        self.lyrics_sel = self
            .lyrics_sel
            .min(last(library.lyrics.ready().map_or(0, |l| l.lines.len())));
    }

    fn entry(&self, index: usize, state: &AppState) -> Option<Entry> {
        let library = &state.library;
        let media = |item: &MediaItem| Entry::Media {
            uri: item.uri.clone(),
            kind: item.kind,
        };
        match self.tab {
            Tab::Library => library.collection.ready()?.items.get(index).map(media),
            Tab::Search => search_items(library.search.ready()?)
                .get(index)
                .map(|item| media(item)),
            Tab::Queue => state.queue.upcoming.get(index).map(|q| Entry::Media {
                uri: q.track.uri.clone(),
                kind: q.track.kind,
            }),
            Tab::Devices => library
                .devices
                .ready()?
                .get(index)
                .map(|d| Entry::Device { id: d.id.clone() }),
            Tab::Lyrics => library
                .lyrics
                .ready()?
                .lines
                .get(index)
                .map(|line| Entry::Lyric {
                    time_ms: line.time_ms,
                }),
        }
    }

    fn switch_tab(&mut self, tab: Tab, out: &mut Vec<AppCommand>) {
        if tab != self.tab {
            self.previous_tab = self.tab;
            self.tab = tab;
        }
        self.focus = Focus::Main;
        match tab {
            Tab::Devices => out.push(AppCommand::LoadDevices),
            // From here on the core keeps the lyrics in step with the track.
            Tab::Lyrics => out.push(AppCommand::LoadLyrics),
            _ => {}
        }
    }

    fn open(&mut self, uri: String, out: &mut Vec<AppCommand>) {
        out.push(AppCommand::OpenCollection { uri });
        self.switch_tab(Tab::Library, out);
        self.library_sel = 0;
        self.offsets.library = 0;
    }

    fn start_search(&mut self, out: &mut Vec<AppCommand>) {
        self.switch_tab(Tab::Search, out);
        self.mode = Mode::SearchInput;
        self.input.clear();
    }

    /// Enter or a double click on a playlist in the sidebar.
    fn activate_sidebar(&mut self, state: &AppState, out: &mut Vec<AppCommand>) {
        let items = sidebar_items(state, &self.collapsed);
        match items.get(self.sidebar_sel) {
            Some(SideItem { uri: Some(uri), .. }) => self.open((*uri).to_string(), out),
            Some(SideItem { uri: None, .. }) => {
                out.push(AppCommand::OpenLikedSongs);
                self.switch_tab(Tab::Library, out);
                self.library_sel = 0;
                self.offsets.library = 0;
            }
            None => {}
        }
    }

    /// Enter or a double click on an entry of the main list.
    fn activate_main(&mut self, state: &AppState, out: &mut Vec<AppCommand>) {
        match self.entry(self.main_sel(), state) {
            Some(Entry::Media { uri, kind }) => match kind {
                EntityKind::Playlist
                | EntityKind::Album
                | EntityKind::Artist
                | EntityKind::Show
                | EntityKind::Audiobook => {
                    self.open(uri, out);
                }
                _ => out.push(AppCommand::Play { uri }),
            },
            Some(Entry::Device {
                id: Some(device_id),
            }) => {
                out.push(AppCommand::TransferPlayback { device_id });
            }
            // A line of synced lyrics is a place in the song.
            Some(Entry::Lyric {
                time_ms: Some(position_ms),
            }) => out.push(AppCommand::Seek { position_ms }),
            Some(Entry::Device { id: None }) | Some(Entry::Lyric { time_ms: None }) | None => {}
        }
    }

    fn queue_entry(&self, index: usize, state: &AppState, out: &mut Vec<AppCommand>) {
        if let Some(Entry::Media { uri, .. }) = self.entry(index, state) {
            out.push(AppCommand::AddToQueue { uri });
        }
    }

    fn move_to(&mut self, target: isize, state: &AppState, out: &mut Vec<AppCommand>) {
        let len = match self.focus {
            Focus::Sidebar => self.sidebar_len(state),
            Focus::Main => self.main_len(state),
        };
        let clamped = usize::try_from(target.max(0))
            .unwrap_or(0)
            .min(len.saturating_sub(1));
        match self.focus {
            Focus::Sidebar => self.sidebar_sel = clamped,
            Focus::Main => *self.main_sel_mut() = clamped,
        }
        if self.focus == Focus::Main
            && self.tab == Tab::Library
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
        let current = match self.focus {
            Focus::Sidebar => self.sidebar_sel,
            Focus::Main => self.main_sel(),
        };
        let current = isize::try_from(current).unwrap_or(isize::MAX);
        self.move_to(current.saturating_add(delta), state, out);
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
            KeyCode::Char('/') => self.start_search(&mut out),
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Sidebar => Focus::Main,
                    Focus::Main => Focus::Sidebar,
                }
            }
            KeyCode::Char('1') => self.switch_tab(Tab::Library, &mut out),
            KeyCode::Char('2') => self.switch_tab(Tab::Search, &mut out),
            KeyCode::Char('3') => self.switch_tab(Tab::Queue, &mut out),
            KeyCode::Char('4') | KeyCode::Char('l') => self.switch_tab(Tab::Lyrics, &mut out),
            KeyCode::Char('5') | KeyCode::Char('d') => self.switch_tab(Tab::Devices, &mut out),
            KeyCode::Backspace => {
                let previous = self.previous_tab;
                self.switch_tab(previous, &mut out);
            }
            KeyCode::Char('z') => self.compact = !self.compact,
            KeyCode::Char('x') => {
                // Fold the section the selection is in; with the selection on
                // the liked songs, bring every section back.
                let kind = sidebar_items(state, &self.collapsed)
                    .get(self.sidebar_sel)
                    .map(|item| item.kind);
                match kind {
                    Some(SideKind::LikedSongs) | None => self.collapsed.clear(),
                    Some(kind) => self.toggle_section(kind, state),
                }
                self.focus = Focus::Sidebar;
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1, state, &mut out),
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1, state, &mut out),
            KeyCode::PageDown => self.move_by(PAGE_STEP, state, &mut out),
            KeyCode::PageUp => self.move_by(-PAGE_STEP, state, &mut out),
            KeyCode::Home | KeyCode::Char('g') => self.move_to(0, state, &mut out),
            KeyCode::End | KeyCode::Char('G') => self.move_to(isize::MAX, state, &mut out),
            KeyCode::Enter => match self.focus {
                Focus::Sidebar => self.activate_sidebar(state, &mut out),
                Focus::Main => self.activate_main(state, &mut out),
            },
            KeyCode::Char('p') => {
                let uri = match self.focus {
                    Focus::Sidebar => sidebar_items(state, &self.collapsed)
                        .get(self.sidebar_sel)
                        .and_then(|item| item.uri)
                        .map(str::to_owned),
                    Focus::Main => match self.entry(self.main_sel(), state) {
                        Some(Entry::Media { uri, .. }) => Some(uri),
                        _ => None,
                    },
                };
                if let Some(uri) = uri {
                    out.push(AppCommand::Play { uri });
                }
            }
            KeyCode::Char('P') => self.play_open(state, &mut out),
            KeyCode::Char('f') => {
                if self.focus == Focus::Main && self.tab == Tab::Library {
                    self.play_from(self.library_sel, state, &mut out);
                }
            }
            KeyCode::Char('A') => self.queue_open(state, &mut out),
            KeyCode::Char('a') => {
                if self.focus == Focus::Main {
                    self.queue_entry(self.main_sel(), state, &mut out);
                }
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
            KeyCode::Char('R') => out.push(if self.tab == Tab::Devices {
                AppCommand::LoadDevices
            } else {
                AppCommand::LoadLibrary
            }),
            _ => {}
        }
        out
    }

    fn play_open(&self, state: &AppState, out: &mut Vec<AppCommand>) {
        let Some(collection) = state.library.collection.ready() else {
            return;
        };
        if collection.uri == sp_core::LIKED_SONGS_URI {
            // The liked songs are not a playable context: start at the top.
            self.play_from(0, state, out);
        } else {
            out.push(AppCommand::Play {
                uri: collection.uri.clone(),
            });
        }
    }

    /// Plays entry ~index~ of the open collection and queues what follows it.
    fn play_from(&self, index: usize, state: &AppState, out: &mut Vec<AppCommand>) {
        let Some(collection) = state.library.collection.ready() else {
            return;
        };
        let mut uris = collection.items.iter().skip(index).map(|i| i.uri.clone());
        if let Some(uri) = uris.next() {
            out.push(AppCommand::PlayThenQueue {
                uri,
                then: uris.collect(),
            });
        }
    }

    fn queue_open(&self, state: &AppState, out: &mut Vec<AppCommand>) {
        if let Some(collection) = state.library.collection.ready() {
            out.push(AppCommand::QueueAll {
                uris: collection.items.iter().map(|i| i.uri.clone()).collect(),
            });
        }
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

    /// The topmost region under a cell of the frame on screen.
    fn region_at(&self, column: u16, row: u16) -> Option<Region> {
        let position = Position::new(column, row);
        self.regions
            .iter()
            .rev()
            .find(|region| region.rect.contains(position))
            .copied()
    }

    /// Handles one mouse event. `now_ms` tells a double click from two clicks.
    pub fn on_mouse(
        &mut self,
        event: MouseEvent,
        state: &AppState,
        now_ms: u64,
    ) -> Vec<AppCommand> {
        let mut out = Vec::new();
        if self.help {
            if matches!(event.kind, MouseEventKind::Down(_)) {
                self.help = false;
            }
            return out;
        }
        // Releasing the button ends a scrub wherever the pointer is by then.
        if event.kind == MouseEventKind::Up(MouseButton::Left) {
            if let Some(position_ms) = self.scrub_ms.take() {
                out.push(AppCommand::Seek { position_ms });
            }
            return out;
        }
        if event.kind == MouseEventKind::Drag(MouseButton::Left) && self.scrub_ms.is_some() {
            let bar = self.regions.iter().find(|r| r.hit == Hit::Seek).copied();
            if let (Some(bar), Some(duration)) = (bar, state.playback.duration_ms()) {
                self.scrub_ms = Some((ratio(bar.rect, event.column) * duration as f64) as u64);
            }
            return out;
        }
        let Some(region) = self.region_at(event.column, event.row) else {
            return out;
        };
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if self.mode == Mode::SearchInput && region.hit != Hit::SearchField {
                    self.mode = Mode::Normal;
                }
                let double = self.last_click.is_some_and(|(hit, at)| {
                    hit == region.hit && now_ms.saturating_sub(at) <= DOUBLE_CLICK_MS
                });
                // A third press starts over instead of activating again.
                self.last_click = (!double).then_some((region.hit, now_ms));
                self.press(region, event.column, double, state, &mut out);
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if let Hit::Row(index) = region.hit {
                    self.focus = Focus::Main;
                    *self.main_sel_mut() = index;
                    self.queue_entry(index, state, &mut out);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if region.hit == Hit::Volume {
                    out.push(AppCommand::SetVolume {
                        volume: (ratio(region.rect, event.column) * 100.0).round() as u8,
                    });
                }
            }
            MouseEventKind::ScrollDown => self.wheel(region.hit, 1, state, &mut out),
            MouseEventKind::ScrollUp => self.wheel(region.hit, -1, state, &mut out),
            _ => {}
        }
        out
    }

    fn press(
        &mut self,
        region: Region,
        column: u16,
        double: bool,
        state: &AppState,
        out: &mut Vec<AppCommand>,
    ) {
        match region.hit {
            Hit::Tab(Tab::Search) | Hit::SearchField => self.start_search(out),
            Hit::Tab(tab) => self.switch_tab(tab, out),
            Hit::Sidebar(index) => {
                self.focus = Focus::Sidebar;
                self.sidebar_sel = index;
                if double {
                    self.activate_sidebar(state, out);
                }
            }
            Hit::Row(index) => {
                self.focus = Focus::Main;
                self.move_to(isize::try_from(index).unwrap_or(isize::MAX), state, out);
                if double {
                    self.activate_main(state, out);
                }
            }
            Hit::AddRow(index) => self.queue_entry(index, state, out),
            Hit::Section(kind) => {
                self.focus = Focus::Sidebar;
                self.toggle_section(kind, state);
            }
            Hit::SidebarArea => self.focus = Focus::Sidebar,
            Hit::MainArea => self.focus = Focus::Main,
            Hit::PlayOpen => self.play_open(state, out),
            Hit::QueueOpen => self.queue_open(state, out),
            Hit::Shuffle => out.push(AppCommand::ToggleShuffle),
            Hit::Repeat => out.push(AppCommand::CycleRepeat),
            Hit::Previous => out.push(AppCommand::Previous),
            Hit::Toggle => out.push(AppCommand::TogglePlayPause),
            Hit::Next => out.push(AppCommand::Next),
            Hit::Seek => {
                if let Some(duration) = state.playback.duration_ms() {
                    // Sent when the button is released, so a drag is one seek.
                    self.scrub_ms = Some((ratio(region.rect, column) * duration as f64) as u64);
                }
            }
            Hit::Volume => out.push(AppCommand::SetVolume {
                volume: (ratio(region.rect, column) * 100.0).round() as u8,
            }),
            Hit::Help => self.help = true,
            Hit::Compact => self.compact = !self.compact,
        }
    }

    fn wheel(&mut self, hit: Hit, direction: isize, state: &AppState, out: &mut Vec<AppCommand>) {
        let focus = match hit {
            Hit::Sidebar(_) | Hit::Section(_) | Hit::SidebarArea => Focus::Sidebar,
            Hit::Row(_) | Hit::AddRow(_) | Hit::MainArea => Focus::Main,
            Hit::Volume => {
                let delta = if direction < 0 {
                    VOLUME_STEP
                } else {
                    -VOLUME_STEP
                };
                out.push(AppCommand::AdjustVolume { delta });
                return;
            }
            Hit::Seek => {
                out.push(AppCommand::SeekRelative {
                    delta_ms: if direction < 0 {
                        SEEK_STEP_MS
                    } else {
                        -SEEK_STEP_MS
                    },
                });
                return;
            }
            _ => return,
        };
        // The wheel scrolls the list under the pointer without stealing focus.
        let keep = self.focus;
        self.focus = focus;
        self.move_by(direction * WHEEL_STEP, state, out);
        self.focus = keep;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use sp_core::{Collection, ConnectDevice, Load, QueueItem, Track};

    use super::*;

    pub(crate) fn item(kind: EntityKind, id: &str) -> MediaItem {
        MediaItem {
            uri: format!("spotify:{}:{id}", kind.as_str()),
            kind,
            name: format!("{} {id}", kind.as_str()),
            detail: "someone".into(),
            album: Some("an album".into()),
            duration_ms: Some(61_000),
            ..Default::default()
        }
    }

    /// A state with two playlists, a search result of every kind, an open
    /// playlist with more pages, two queued tracks and two devices.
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
            ..Default::default()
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
        state.library.lyrics = Load::Ready(sp_core::Lyrics {
            track_uri: "spotify:track:c1".into(),
            instrumental: false,
            lines: [
                (5_000, "first line"),
                (10_000, "second line"),
                (70_000, "third line"),
            ]
            .into_iter()
            .map(|(at, text)| sp_core::LyricLine {
                time_ms: Some(at),
                text: text.into(),
            })
            .collect(),
        });
        state.library.devices = Load::Ready(vec![
            ConnectDevice {
                id: Some("dev-a".into()),
                name: "Desk".into(),
                kind: "Computer".into(),
                is_active: true,
                volume: Some(40),
            },
            ConnectDevice {
                id: Some("dev-b".into()),
                name: "Kitchen".into(),
                kind: "Speaker".into(),
                is_active: false,
                volume: None,
            },
        ]);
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
            (KeyCode::Char('R'), AppCommand::LoadLibrary),
        ] {
            assert_eq!(press(&mut ui, &state, key), vec![expected]);
        }
        assert!(!ui.quit);
        press(&mut ui, &state, KeyCode::Char('z'));
        assert!(ui.compact);
        press(&mut ui, &state, KeyCode::Char('q'));
        assert!(ui.quit);
    }

    #[test]
    fn enter_opens_containers_plays_tracks_and_transfers_to_devices() {
        let state = sample_state();
        let mut ui = Ui::default();
        // Sidebar: the liked songs come first.
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::OpenLikedSongs]
        );
        press(&mut ui, &state, KeyCode::Tab);
        // The second playlist opens in the Library tab.
        press(&mut ui, &state, KeyCode::Down);
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::OpenCollection {
                uri: "spotify:playlist:p2".into()
            }]
        );
        assert_eq!((ui.tab, ui.focus), (Tab::Library, Focus::Main));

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
        // `f` plays from the selected track on; `A` queues the whole list.
        ui.library_sel = 6;
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('f')),
            vec![AppCommand::PlayThenQueue {
                uri: "spotify:track:c6".into(),
                then: vec!["spotify:track:c7".into()],
            }]
        );
        let all = press(&mut ui, &state, KeyCode::Char('A'));
        assert!(matches!(&all[..], [AppCommand::QueueAll { uris }] if uris.len() == 8));
        ui.library_sel = 0;

        // Search tab: the album plays as a whole with `p` and opens with Enter,
        // which brings the Library tab back.
        press(&mut ui, &state, KeyCode::Char('2'));
        assert_eq!(ui.tab, Tab::Search);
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
        assert_eq!(ui.tab, Tab::Library);
        // Backspace returns to where we came from.
        press(&mut ui, &state, KeyCode::Backspace);
        assert_eq!(ui.tab, Tab::Search);

        // Queue tab.
        press(&mut ui, &state, KeyCode::Char('3'));
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::Play {
                uri: "spotify:track:q1".into()
            }]
        );

        // Devices tab: opening it loads the list, Enter transfers.
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('5')),
            vec![AppCommand::LoadDevices]
        );
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::TransferPlayback {
                device_id: "dev-b".into()
            }]
        );
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('R')),
            vec![AppCommand::LoadDevices]
        );

        // Lyrics tab: opening it asks for lyrics; Enter on a timed line seeks.
        assert_eq!(
            press(&mut ui, &state, KeyCode::Char('4')),
            vec![AppCommand::LoadLyrics]
        );
        press(&mut ui, &state, KeyCode::Down);
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::Seek {
                position_ms: 10_000
            }]
        );
    }

    #[test]
    fn moving_stays_in_bounds_and_asks_for_the_next_page_near_the_end() {
        let state = sample_state();
        let mut ui = Ui {
            focus: Focus::Main,
            ..Ui::default()
        };
        assert!(press(&mut ui, &state, KeyCode::Up).is_empty());
        assert_eq!(ui.library_sel, 0);
        assert!(press(&mut ui, &state, KeyCode::Down).is_empty());
        assert!(press(&mut ui, &state, KeyCode::Down).is_empty());
        // Row 3 of 8 is within five rows of the end.
        assert_eq!(
            press(&mut ui, &state, KeyCode::Down),
            vec![AppCommand::LoadMoreCollection]
        );
        press(&mut ui, &state, KeyCode::Char('G'));
        assert_eq!(ui.library_sel, 7);
        press(&mut ui, &state, KeyCode::PageDown);
        assert_eq!(ui.library_sel, 7);
        press(&mut ui, &state, KeyCode::Char('g'));
        assert_eq!(ui.library_sel, 0);
        // Tab moves the keys to the sidebar and back.
        press(&mut ui, &state, KeyCode::Tab);
        press(&mut ui, &state, KeyCode::Char('G'));
        assert_eq!((ui.sidebar_sel, ui.library_sel), (2, 0));

        // A list that shrank pulls the selection back in.
        ui.library_sel = 99;
        ui.queue_sel = 99;
        ui.devices_sel = 99;
        ui.clamp(&state);
        assert_eq!((ui.library_sel, ui.queue_sel, ui.devices_sel), (7, 1, 1));
        ui.clamp(&AppState::default());
        assert_eq!((ui.library_sel, ui.queue_sel, ui.sidebar_sel), (0, 0, 0));
    }

    #[test]
    fn sidebar_sections_fold_and_the_selection_follows() {
        let mut state = sample_state();
        state.library.albums = Load::Ready(vec![item(EntityKind::Album, "a1")]);
        state.library.artists = Load::Ready(vec![item(EntityKind::Artist, "r1")]);
        let mut ui = Ui::default();
        let names = |ui: &Ui| -> Vec<String> {
            sidebar_items(&state, &ui.collapsed)
                .iter()
                .map(|i| i.uri.unwrap_or("liked").to_string())
                .collect()
        };
        assert_eq!(names(&ui).len(), 5);
        // Selection on the album (row 3); folding the playlists above it
        // keeps it on the album.
        ui.sidebar_sel = 3;
        ui.toggle_section(SideKind::Playlist, &state);
        assert_eq!(
            names(&ui),
            ["liked", "spotify:album:a1", "spotify:artist:r1"]
        );
        assert_eq!(ui.sidebar_sel, 1);
        // `x` folds the section under the selection and steps above it.
        press(&mut ui, &state, KeyCode::Char('x'));
        assert_eq!(names(&ui), ["liked", "spotify:artist:r1"]);
        assert_eq!(ui.sidebar_sel, 0);
        // On the liked songs, `x` brings everything back.
        press(&mut ui, &state, KeyCode::Char('x'));
        assert_eq!(names(&ui).len(), 5);
        // Enter still opens what the row shows after folding.
        ui.toggle_section(SideKind::Playlist, &state);
        ui.sidebar_sel = 1;
        assert_eq!(
            press(&mut ui, &state, KeyCode::Enter),
            vec![AppCommand::OpenCollection {
                uri: "spotify:album:a1".into()
            }]
        );
    }

    #[test]
    fn the_search_prompt_takes_text_until_enter_or_escape() {
        let state = sample_state();
        let mut ui = Ui::default();
        press(&mut ui, &state, KeyCode::Char('/'));
        assert_eq!((ui.mode, ui.tab), (Mode::SearchInput, Tab::Search));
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
        assert_eq!((ui.mode, ui.focus), (Mode::Normal, Focus::Main));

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
