//! Drawing. Reads [`AppState`] and [`Ui`], decides nothing, and records where
//! the clickable things ended up so that the mouse can find them.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use sp_core::{
    AppState, AuthState, Collection, EntityKind, Load, MediaItem, PlaybackStatus, RepeatMode,
    SoloistStatus,
};

use crate::ui::{Focus, Hit, Mode, Region, SideKind, Tab, Ui, sections, sidebar_items};

const BG: Color = Color::Rgb(11, 12, 14);
const FG: Color = Color::Rgb(231, 233, 237);
const SOFT: Color = Color::Rgb(160, 166, 178);
const DIM: Color = Color::Rgb(111, 119, 133);
const RULE: Color = Color::Rgb(40, 45, 55);
const ACCENT: Color = Color::Rgb(138, 180, 255);
const SELECTED: Color = Color::Rgb(27, 33, 47);
const SELECTED_UNFOCUSED: Color = Color::Rgb(19, 22, 29);
const WARN: Color = Color::Rgb(240, 200, 110);
const ERROR: Color = Color::Rgb(255, 120, 120);

const SIDEBAR_WIDTH: u16 = 28;
/// On a wide terminal the sidebar grows to hold the 32-column cover.
const WIDE_SIDEBAR_WIDTH: u16 = 34;
const WIDE_MIN_WIDTH: u16 = 120;
/// Below this width only the focused list is shown.
const TWO_PANE_MIN_WIDTH: u16 = 80;
const VOLUME_CELLS: u16 = 10;
/// Days left at which the Soloist build expiry is shown.
const EXPIRY_WARNING_DAYS: u32 = 14;

const HELP: &[(&str, &str)] = &[
    ("1 2 3 4 5", "Library, Search, Queue, Lyrics, Devices"),
    ("Tab", "switch between the playlists and the main list"),
    ("j k / arrows", "move      g G PgUp PgDn  jump"),
    ("Enter", "open a playlist, album or artist; play a track"),
    (
        "p",
        "play the selected item (a playlist or album as a whole)",
    ),
    ("P", "play the open playlist or album from the start"),
    ("f", "play from the selected track on (queues the rest)"),
    ("a", "add the selected track to the queue      A  queue all"),
    ("/", "search      Backspace  previous tab"),
    ("Space", "play / pause      n b  next / previous"),
    ("Left Right", "seek 5 s      + -  volume"),
    ("s r", "shuffle / repeat      z  compact rows"),
    ("x", "fold the sidebar section under the selection"),
    ("R", "reload      Esc  dismiss an error"),
    ("q", "quit (playback continues)"),
    ("", ""),
    ("Mouse", "click selects, double-click opens or plays,"),
    ("", "right-click queues, the wheel scrolls, a click on a"),
    ("", "sidebar heading folds that section;"),
    ("", "the bars, buttons and tabs are all clickable"),
];

/// `m:ss` (or `h:mm:ss`) from milliseconds.
fn clock(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Text as it is safe to put in a cell. Variation selectors and zero-width
/// joiners are dropped: terminals disagree on how wide the sequences they
/// form are, and a disagreement leaves stale characters on screen.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{FE0F}' | '\u{FE0E}' | '\u{200D}') && !c.is_control())
        .collect()
}

fn width_of(text: &str) -> u16 {
    u16::try_from(Line::from(text).width()).unwrap_or(u16::MAX)
}

fn fg(color: Color) -> Style {
    Style::new().fg(color)
}

fn bold(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

/// One line built left to right, remembering which stretches are clickable.
#[derive(Default)]
struct Strip {
    spans: Vec<Span<'static>>,
    hits: Vec<(u16, u16, Hit)>,
    width: u16,
}

impl Strip {
    fn text(&mut self, text: impl Into<String>, style: Style) -> &mut Self {
        let text = text.into();
        self.width = self.width.saturating_add(width_of(&text));
        self.spans.push(Span::styled(text, style));
        self
    }

    fn button(&mut self, text: impl Into<String>, style: Style, hit: Hit) -> &mut Self {
        let text = text.into();
        let width = width_of(&text);
        self.hits.push((self.width, width, hit));
        self.text(text, style)
    }

    /// Draws the strip into `area` (one row), clipped to it.
    fn render(self, frame: &mut Frame, area: Rect, regions: &mut Vec<Region>) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        for (start, width, hit) in self.hits {
            if start >= area.width {
                continue;
            }
            regions.push(Region {
                rect: Rect::new(area.x + start, area.y, width.min(area.width - start), 1),
                hit,
            });
        }
        frame.render_widget(Paragraph::new(Line::from(self.spans)), area);
    }

    /// Draws the strip against the right edge of `area` and returns what is
    /// left of the row to its left.
    fn render_right(self, frame: &mut Frame, area: Rect, regions: &mut Vec<Region>) -> Rect {
        let width = self.width.min(area.width);
        let right = Rect::new(area.right() - width, area.y, width, area.height.min(1));
        self.render(frame, right, regions);
        Rect::new(area.x, area.y, area.width - width, area.height)
    }
}

/// One entry of a list: a heading, or a row with up to four columns.
struct Entry {
    /// Position in the underlying list; `None` for a heading.
    index: Option<usize>,
    marker: String,
    title: String,
    sub: String,
    album: String,
    time: String,
    /// Drawn in the accent colour (the playing track, the open playlist).
    lit: bool,
}

impl Entry {
    fn heading(title: &str) -> Self {
        Self {
            index: None,
            marker: String::new(),
            title: title.to_string(),
            sub: String::new(),
            album: String::new(),
            time: String::new(),
            lit: false,
        }
    }

    fn media(index: usize, item: &MediaItem, numbered: bool, state: &AppState) -> Self {
        let playing = state
            .playback
            .track
            .as_ref()
            .is_some_and(|t| t.uri == item.uri);
        Self {
            index: Some(index),
            marker: if playing {
                "▶".into()
            } else if numbered {
                (index + 1).to_string()
            } else {
                String::new()
            },
            title: clean(&item.name),
            sub: clean(&item.detail),
            album: item.album.as_deref().map(clean).unwrap_or_default(),
            time: item.duration_ms.map(clock).unwrap_or_default(),
            lit: playing,
        }
    }
}

struct ListLook {
    /// Title over subtitle, instead of side by side.
    two_line: bool,
    focused: bool,
    /// Show the "add to queue" mark on the selected row.
    add: bool,
    hit: fn(usize) -> Hit,
    /// Colour of an ordinary title.
    title: Color,
}

fn entry_height(entry: &Entry, two_line: bool) -> u16 {
    if two_line && entry.index.is_some() && !entry.sub.is_empty() {
        2
    } else {
        1
    }
}

/// Moves `offset` just far enough that the selected entry is fully visible.
fn scroll_to(entries: &[Entry], selected: usize, offset: &mut usize, height: u16, two_line: bool) {
    let Some(position) = entries.iter().position(|e| e.index == Some(selected)) else {
        *offset = (*offset).min(entries.len().saturating_sub(1));
        return;
    };
    if position < *offset {
        // Keep a heading directly above the selection on screen with it.
        let heading_above = position > 0 && entries[position - 1].index.is_none();
        *offset = if heading_above {
            position - 1
        } else {
            position
        };
    }
    loop {
        let bottom: u16 = entries[*offset..=position]
            .iter()
            .map(|e| entry_height(e, two_line))
            .sum();
        if bottom <= height || *offset >= position {
            break;
        }
        *offset += 1;
    }
}

fn cell(frame: &mut Frame, x: u16, y: u16, width: u16, text: &str, style: Style, right: bool) {
    if width == 0 {
        return;
    }
    let mut line = Line::styled(text.to_string(), style);
    if right {
        line = line.right_aligned();
    }
    frame.render_widget(Paragraph::new(line), Rect::new(x, y, width, 1));
}

fn draw_list(
    frame: &mut Frame,
    area: Rect,
    entries: &[Entry],
    selected: usize,
    offset: &mut usize,
    look: &ListLook,
    regions: &mut Vec<Region>,
) -> Vec<(usize, Rect)> {
    // Where each heading that is on screen was drawn, by entry position.
    let mut headings = Vec::new();
    if area.width < 8 || area.height == 0 || entries.is_empty() {
        return headings;
    }
    scroll_to(entries, selected, offset, area.height, look.two_line);
    let has = |pick: fn(&Entry) -> &String| entries.iter().any(|e| !pick(e).is_empty());
    let (has_sub, has_album, has_time) = (has(|e| &e.sub), has(|e| &e.album), has(|e| &e.time));
    // Room for the widest marker (a track number, a glyph) and a gap.
    let marker_width = entries
        .iter()
        .map(|e| width_of(&e.marker))
        .max()
        .unwrap_or(0)
        .clamp(1, 4)
        + 2;
    let time_width: u16 = if has_time { 8 } else { 0 };
    let add_width: u16 = if look.add { 4 } else { 1 };
    let flexible = area
        .width
        .saturating_sub(marker_width + time_width + add_width);
    let album_width = if has_album && area.width >= 72 {
        flexible / 3
    } else {
        0
    };
    let sub_width = if has_sub && !look.two_line {
        (flexible - album_width) * 2 / 5
    } else {
        0
    };
    let title_width = flexible - album_width - sub_width;

    let mut y = area.y;
    let mut drawn = 0;
    for (position, entry) in entries.iter().enumerate().skip(*offset) {
        if y >= area.bottom() {
            break;
        }
        drawn += 1;
        let height = entry_height(entry, look.two_line).min(area.bottom() - y);
        let row = Rect::new(area.x, y, area.width, height);
        let Some(index) = entry.index else {
            cell(
                frame,
                area.x + 2,
                y,
                area.width - 2,
                &entry.title,
                fg(DIM),
                false,
            );
            headings.push((position, row));
            y += height;
            continue;
        };
        let is_selected = index == selected;
        if is_selected {
            let shade = if look.focused {
                SELECTED
            } else {
                SELECTED_UNFOCUSED
            };
            frame.render_widget(Block::new().style(Style::new().bg(shade)), row);
        }
        let title_style = if entry.lit {
            bold(ACCENT)
        } else if look.two_line || is_selected {
            bold(look.title)
        } else {
            fg(look.title)
        };
        let mut x = area.x;
        let marker_style = if entry.lit { fg(ACCENT) } else { fg(DIM) };
        cell(
            frame,
            x,
            y,
            marker_width - 1,
            &entry.marker,
            marker_style,
            true,
        );
        x += marker_width;
        cell(
            frame,
            x,
            y,
            title_width.saturating_sub(1),
            &entry.title,
            title_style,
            false,
        );
        if look.two_line && height == 2 {
            cell(
                frame,
                x,
                y + 1,
                title_width.saturating_sub(1),
                &entry.sub,
                fg(DIM),
                false,
            );
        }
        x += title_width;
        cell(
            frame,
            x,
            y,
            sub_width.saturating_sub(1),
            &entry.sub,
            fg(DIM),
            false,
        );
        x += sub_width;
        cell(
            frame,
            x,
            y,
            album_width.saturating_sub(1),
            &entry.album,
            fg(DIM),
            false,
        );
        x += album_width;
        cell(
            frame,
            x,
            y,
            time_width.saturating_sub(1),
            &entry.time,
            fg(DIM),
            true,
        );
        x += time_width;
        regions.push(Region {
            rect: row,
            hit: (look.hit)(index),
        });
        if look.add && is_selected {
            cell(frame, x, y, add_width, " +", bold(ACCENT), false);
            regions.push(Region {
                rect: Rect::new(x, y, add_width, 1),
                hit: Hit::AddRow(index),
            });
        }
        y += height;
    }
    // A mark in the corner when the list goes on beyond what is shown.
    let (edge, first) = (area.right() - 1, *offset);
    if first > 0 {
        cell(frame, edge, area.y, 1, "↑", fg(ACCENT), false);
    }
    if first + drawn < entries.len() {
        cell(frame, edge, area.bottom() - 1, 1, "↓", fg(ACCENT), false);
    }
    headings
}

/// A message in place of a list.
fn note(frame: &mut Frame, area: Rect, text: &str, color: Color) {
    if area.width < 4 || area.height == 0 {
        return;
    }
    let inner = Rect::new(area.x + 2, area.y, area.width - 3, area.height);
    frame.render_widget(
        Paragraph::new(text.to_string())
            .style(fg(color))
            .wrap(Wrap { trim: true }),
        inner,
    );
}

/// Draws the reason a list is missing. Returns `true` when there is one.
fn load_note<T>(frame: &mut Frame, area: Rect, load: &Load<T>, idle: &str) -> bool {
    match load {
        Load::Ready(_) => return false,
        Load::Idle => note(frame, area, idle, DIM),
        Load::Loading => note(frame, area, "Loading…", DIM),
        Load::Failed(reason) => note(frame, area, reason, ERROR),
    }
    true
}

fn rule(frame: &mut Frame, area: Rect) {
    frame.render_widget(
        Paragraph::new("─".repeat(usize::from(area.width))).style(fg(RULE)),
        area,
    );
}

fn draw_tabs(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState) {
    let mut right = Strip::default();
    let (label, color) = match (&state.soloist, &state.device) {
        (SoloistStatus::Connected, Some(device)) if !device.logged_in => (
            format!("○ {} · pair soloist once", clean(&device.device_name)),
            WARN,
        ),
        (SoloistStatus::Connected, Some(device)) if device.is_active => {
            (format!("◉ {}", clean(&device.device_name)), ACCENT)
        }
        (SoloistStatus::Connected, Some(device)) => {
            (format!("○ {}", clean(&device.device_name)), DIM)
        }
        (SoloistStatus::Connecting, _) => ("connecting…".to_string(), DIM),
        (SoloistStatus::Reconnecting { attempt }, _) => {
            (format!("reconnecting ({attempt})…"), WARN)
        }
        (SoloistStatus::BinaryNotFound, _) => ("soloist not found".to_string(), ERROR),
        (SoloistStatus::BinaryExpired, _) => ("soloist build expired".to_string(), ERROR),
        (SoloistStatus::Failed { .. }, _) => ("soloist failed".to_string(), ERROR),
        _ => ("soloist not connected".to_string(), WARN),
    };
    right.button(label, fg(color), Hit::Tab(Tab::Devices));
    if let Some(quality) = &state.playback.audio_quality {
        right.text(format!("   {}", quality.badge().to_uppercase()), fg(DIM));
    }
    right.text("  ", fg(DIM));
    let rows = if ui.compact { " ≡ " } else { " = " };
    right.button(rows, fg(DIM), Hit::Compact);
    right.button(" ? ", fg(DIM), Hit::Help);
    right.text(" ", fg(DIM));
    let left_area = right.render_right(frame, area, &mut ui.regions);

    let mut left = Strip::default();
    left.text("  ", fg(DIM));
    for tab in Tab::ALL {
        let style = if tab == ui.tab {
            Style::new().fg(BG).bg(FG).add_modifier(Modifier::BOLD)
        } else {
            fg(DIM)
        };
        left.button(format!(" {} ", tab.label()), style, Hit::Tab(tab));
        left.text(" ", fg(DIM));
    }
    left.render(frame, left_area, &mut ui.regions);
}

fn draw_sidebar(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState) {
    if area.height < 3 || area.width < 8 {
        return;
    }
    ui.regions.push(Region {
        rect: area,
        hit: Hit::SidebarArea,
    });
    // The playing track's cover sits at the bottom of the sidebar, in the
    // largest size that leaves the list at least a dozen rows.
    let fits =
        |size: crate::cover::Size| area.height >= size.rows + 14 && area.width >= size.columns + 2;
    let chosen = ui.cover.as_ref().and_then(|cover| {
        if fits(crate::cover::LARGE) {
            Some((crate::cover::LARGE, &cover.large))
        } else if fits(crate::cover::SMALL) {
            Some((crate::cover::SMALL, &cover.small))
        } else {
            None
        }
    });
    let area = match chosen {
        Some((size, grid)) => {
            let top = area.bottom() - size.rows - 1;
            let left = area.x + (area.width - size.columns) / 2;
            for (row, cells) in grid.iter().enumerate() {
                let spans: Vec<Span> = cells
                    .iter()
                    .map(|cell| {
                        let [fr, fg_, fb] = cell.foreground;
                        let [br, bg_, bb] = cell.background;
                        Span::styled(
                            cell.glyph.to_string(),
                            Style::new()
                                .fg(Color::Rgb(fr, fg_, fb))
                                .bg(Color::Rgb(br, bg_, bb)),
                        )
                    })
                    .collect();
                let y = top + u16::try_from(row).unwrap_or(0);
                frame.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(left, y, size.columns, 1),
                );
            }
            Rect::new(area.x, area.y, area.width, area.height - size.rows - 2)
        }
        None => area,
    };
    let library = &state.library;
    let open = library.collection.ready().map(|c| c.uri.as_str());
    let row = |index: usize, name: &str, is_open: bool| Entry {
        index: Some(index),
        marker: if is_open { "●".into() } else { " ".into() },
        title: clean(name),
        sub: String::new(),
        album: String::new(),
        time: String::new(),
        lit: false,
    };
    let items = sidebar_items(state, &ui.collapsed);
    let mut entries = vec![
        Entry::heading("LIBRARY"),
        row(0, "Liked Songs", open == Some(sp_core::LIKED_SONGS_URI)),
    ];
    // Entry position of each section heading, to make them clickable.
    let mut section_at: Vec<(usize, SideKind)> = Vec::new();
    let mut index = 1;
    for (kind, list) in sections(state) {
        if list.is_empty() {
            continue;
        }
        let folded = ui.collapsed.contains(&kind);
        let name = match kind {
            SideKind::Playlist => "PLAYLISTS",
            SideKind::Album => "ALBUMS",
            SideKind::Artist => "ARTISTS",
            SideKind::LikedSongs => "LIBRARY",
        };
        entries.push(Entry::heading(""));
        section_at.push((entries.len(), kind));
        entries.push(Entry::heading(&format!(
            "{} {name}  {}",
            if folded { "▸" } else { "▾" },
            list.len()
        )));
        if folded {
            continue;
        }
        for item in list {
            entries.push(row(index, &item.name, open == Some(item.uri.as_str())));
            index += 1;
        }
    }
    debug_assert_eq!(index, items.len());
    // Say why the playlists are missing instead of leaving them out silently.
    let status = match &library.playlists {
        Load::Loading => Some(("Loading your library…".to_string(), DIM)),
        Load::Failed(reason) => Some((reason.clone(), ERROR)),
        Load::Idle | Load::Ready(_) => None,
    };
    let list = match status {
        Some((text, color)) if area.height > 8 => {
            note(
                frame,
                Rect::new(area.x, area.bottom() - 4, area.width, 4),
                &text,
                color,
            );
            Rect::new(area.x, area.y, area.width, area.height - 5)
        }
        _ => area,
    };
    let look = ListLook {
        two_line: false,
        focused: ui.focus == Focus::Sidebar,
        add: false,
        hit: Hit::Sidebar,
        title: SOFT,
    };
    let headings = draw_list(
        frame,
        list,
        &entries,
        ui.sidebar_sel,
        &mut ui.offsets.sidebar,
        &look,
        &mut ui.regions,
    );
    for (position, rect) in headings {
        if let Some((_, kind)) = section_at.iter().find(|(at, _)| *at == position) {
            ui.regions.push(Region {
                rect,
                hit: Hit::Section(*kind),
            });
        }
    }
}

fn collection_meta(collection: &Collection) -> String {
    let unit = if collection.kind == EntityKind::Artist {
        "albums"
    } else {
        "tracks"
    };
    let count = match collection.total {
        Some(total) if usize::try_from(total).is_ok_and(|t| t > collection.items.len()) => {
            format!("{} of {total} {unit}", collection.items.len())
        }
        _ => format!("{} {unit}", collection.items.len()),
    };
    let more = if collection.loading_more {
        " · loading…"
    } else {
        ""
    };
    if collection.detail.is_empty() {
        format!("{count}{more}")
    } else {
        format!("{count} · {}{more}", clean(&collection.detail))
    }
}

/// The main pane: one header row, one empty row, then the tab's list.
fn draw_main(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState, now_ms: u64) {
    if area.height < 3 || area.width < 10 {
        return;
    }
    ui.regions.push(Region {
        rect: area,
        hit: Hit::MainArea,
    });
    let header = Rect::new(area.x, area.y, area.width, 1);
    let list = Rect::new(area.x, area.y + 2, area.width, area.height - 2);
    let look = ListLook {
        two_line: !ui.compact,
        focused: ui.focus == Focus::Main,
        add: true,
        hit: Hit::Row,
        title: FG,
    };
    let library = &state.library;
    let mut title = Strip::default();
    title.text("  ", fg(DIM));
    match ui.tab {
        Tab::Library => {
            let Some(collection) = library.collection.ready() else {
                title.text("Nothing open", bold(FG));
                title.render(frame, header, &mut ui.regions);
                load_note(
                    frame,
                    list,
                    &library.collection,
                    "Open a playlist from the left, or an album or artist from a search.",
                );
                return;
            };
            let mut buttons = Strip::default();
            buttons.button(
                " ▶ Play ",
                Style::new().fg(BG).bg(ACCENT).add_modifier(Modifier::BOLD),
                Hit::PlayOpen,
            );
            buttons.text("  ", fg(DIM));
            let shuffle = if state.playback.options.shuffle {
                ACCENT
            } else {
                FG
            };
            buttons.button(
                " ⇄ Shuffle ",
                Style::new().fg(shuffle).bg(RULE),
                Hit::Shuffle,
            );
            if header.width >= 90 {
                buttons.text("  ", fg(DIM));
                buttons.button(
                    " + Queue all ",
                    Style::new().fg(FG).bg(RULE),
                    Hit::QueueOpen,
                );
            }
            buttons.text("  ", fg(DIM));
            let left = buttons.render_right(frame, header, &mut ui.regions);
            title.text(clean(&collection.name), bold(FG));
            title.text(format!("   {}", collection_meta(collection)), fg(DIM));
            title.render(frame, left, &mut ui.regions);
            if collection.items.is_empty() {
                note(frame, list, "Empty.", DIM);
                return;
            }
            let numbered = collection.kind != EntityKind::Artist;
            let entries: Vec<Entry> = collection
                .items
                .iter()
                .enumerate()
                .map(|(i, item)| Entry::media(i, item, numbered, state))
                .collect();
            draw_list(
                frame,
                list,
                &entries,
                ui.library_sel,
                &mut ui.offsets.library,
                &look,
                &mut ui.regions,
            );
        }
        Tab::Search => {
            let typing = ui.mode == Mode::SearchInput;
            let (text, style) = if typing {
                (ui.input.clone(), fg(FG))
            } else if library.search_query.is_empty() {
                (
                    "Search tracks, albums, artists, playlists".to_string(),
                    fg(DIM),
                )
            } else {
                (clean(&library.search_query), bold(FG))
            };
            title.text("⌕ ", fg(if typing { ACCENT } else { DIM }));
            let cursor = header.x + title.width + width_of(&text);
            title.text(text, style);
            ui.regions.push(Region {
                rect: header,
                hit: Hit::SearchField,
            });
            title.render(frame, header, &mut ui.regions);
            if typing {
                frame.set_cursor_position(Position::new(
                    cursor.min(header.right().saturating_sub(1)),
                    header.y,
                ));
            }
            if load_note(
                frame,
                list,
                &library.search,
                "Press / or click the line above, type, and press Enter.",
            ) {
                return;
            }
            let Some(results) = library.search.ready() else {
                return;
            };
            if results.is_empty() {
                note(frame, list, "Nothing found.", DIM);
                return;
            }
            let mut entries = Vec::new();
            let mut index = 0;
            for (heading, items) in [
                ("TRACKS", &results.tracks),
                ("ALBUMS", &results.albums),
                ("ARTISTS", &results.artists),
                ("PLAYLISTS", &results.playlists),
            ] {
                if items.is_empty() {
                    continue;
                }
                entries.push(Entry::heading(heading));
                for item in items {
                    entries.push(Entry::media(index, item, false, state));
                    index += 1;
                }
            }
            draw_list(
                frame,
                list,
                &entries,
                ui.search_sel,
                &mut ui.offsets.search,
                &look,
                &mut ui.regions,
            );
        }
        Tab::Queue => {
            let upcoming = &state.queue.upcoming;
            title.text("Queue", bold(FG));
            title.text(format!("   {} upcoming", upcoming.len()), fg(DIM));
            title.render(frame, header, &mut ui.regions);
            if upcoming.is_empty() {
                note(frame, list, "Nothing queued.", DIM);
                return;
            }
            let entries: Vec<Entry> = upcoming
                .iter()
                .enumerate()
                .map(|(index, queued)| Entry {
                    index: Some(index),
                    marker: (index + 1).to_string(),
                    title: clean(queued.track.display_name()),
                    sub: clean(&queued.track.artist_line()),
                    album: queued
                        .track
                        .album
                        .as_ref()
                        .and_then(|a| a.name.as_deref())
                        .map(clean)
                        .unwrap_or_default(),
                    time: queued.track.duration_ms.map(clock).unwrap_or_default(),
                    lit: false,
                })
                .collect();
            let look = ListLook { add: false, ..look };
            draw_list(
                frame,
                list,
                &entries,
                ui.queue_sel,
                &mut ui.offsets.queue,
                &look,
                &mut ui.regions,
            );
        }
        Tab::Lyrics => {
            title.text("Lyrics", bold(FG));
            let lyrics = library.lyrics.ready();
            let meta = match lyrics {
                Some(lyrics) if lyrics.is_synced() => {
                    "   follows the music · double-click a line to jump there"
                }
                Some(lyrics) if !lyrics.lines.is_empty() => {
                    "   not timed for this track · scroll with j k or the wheel"
                }
                _ => "   from lrclib.net",
            };
            title.text(meta, fg(DIM));
            title.render(frame, header, &mut ui.regions);
            if state.playback.track.is_none() {
                note(frame, list, "Nothing is playing.", DIM);
                return;
            }
            if load_note(frame, list, &library.lyrics, "Loading…") {
                return;
            }
            let Some(lyrics) = lyrics else {
                return;
            };
            if lyrics.lines.is_empty() {
                let text = if lyrics.instrumental {
                    "This track is instrumental."
                } else {
                    "No lyrics were found for this track."
                };
                note(frame, list, text, DIM);
                return;
            }
            let current = lyrics.current_line(state.progress_ms(now_ms));
            // Synced lyrics keep the line being sung a third of the way down;
            // plain ones scroll by hand.
            let top = if lyrics.is_synced() {
                current
                    .unwrap_or(0)
                    .saturating_sub(usize::from(list.height / 3))
            } else {
                ui.lyrics_sel
            };
            for (row, (index, line)) in lyrics.lines.iter().enumerate().skip(top).enumerate() {
                let Ok(row) = u16::try_from(row) else { break };
                if row >= list.height {
                    break;
                }
                let style = match current {
                    Some(now) if index == now => bold(ACCENT),
                    Some(now) if index < now => fg(DIM),
                    _ if lyrics.is_synced() => fg(SOFT),
                    _ => fg(FG),
                };
                let y = list.y + row;
                cell(
                    frame,
                    list.x + 4,
                    y,
                    list.width.saturating_sub(5),
                    &clean(&line.text),
                    style,
                    false,
                );
                ui.regions.push(Region {
                    rect: Rect::new(list.x, y, list.width, 1),
                    hit: Hit::Row(index),
                });
            }
        }
        Tab::Devices => {
            title.text("Devices", bold(FG));
            title.text("   Enter or a double click moves playback there", fg(DIM));
            title.render(frame, header, &mut ui.regions);
            if load_note(frame, list, &library.devices, "No devices loaded.") {
                return;
            }
            let Some(devices) = library.devices.ready() else {
                return;
            };
            if devices.is_empty() {
                note(frame, list, "No devices are online.", DIM);
                return;
            }
            let entries: Vec<Entry> = devices
                .iter()
                .enumerate()
                .map(|(index, device)| Entry {
                    index: Some(index),
                    marker: if device.is_active {
                        "◉".into()
                    } else {
                        "○".into()
                    },
                    title: clean(&device.name),
                    sub: if device.id.is_none() {
                        format!("{} · cannot be controlled from here", device.kind)
                    } else if device.is_active {
                        format!("{} · playing here", device.kind)
                    } else {
                        device.kind.clone()
                    },
                    album: String::new(),
                    time: device
                        .volume
                        .map(|v| format!("vol {v}"))
                        .unwrap_or_default(),
                    lit: device.is_active,
                })
                .collect();
            let look = ListLook { add: false, ..look };
            draw_list(
                frame,
                list,
                &entries,
                ui.devices_sel,
                &mut ui.offsets.devices,
                &look,
                &mut ui.regions,
            );
        }
    }
}

fn draw_scrubber(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState, now_ms: u64) {
    let duration = state.playback.duration_ms().filter(|d| *d > 0);
    let position = ui.scrub_ms.unwrap_or_else(|| state.progress_ms(now_ms));
    let left = format!("  {} ", clock(position));
    let right = match duration {
        Some(duration) => format!(" {}  ", clock(duration)),
        None => "  ".to_string(),
    };
    let (left_width, right_width) = (width_of(&left), width_of(&right));
    if area.width <= left_width + right_width + 2 {
        return;
    }
    let bar = Rect::new(
        area.x + left_width,
        area.y,
        area.width - left_width - right_width,
        1,
    );
    let ratio = duration.map_or(0.0, |d| (position as f64 / d as f64).clamp(0.0, 1.0));
    let filled = ((f64::from(bar.width) * ratio).round() as u16).min(bar.width);
    cell(frame, area.x, area.y, left_width, &left, fg(FG), false);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("━".repeat(usize::from(filled)), fg(ACCENT)),
            Span::styled("━".repeat(usize::from(bar.width - filled)), fg(RULE)),
        ])),
        bar,
    );
    cell(
        frame,
        bar.right(),
        area.y,
        right_width,
        &right,
        fg(FG),
        false,
    );
    if duration.is_some() {
        ui.regions.push(Region {
            rect: bar,
            hit: Hit::Seek,
        });
    }
}

fn draw_transport(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState) {
    let playback = &state.playback;
    let mut right = Strip::default();
    let on = |active: bool| if active { fg(ACCENT) } else { fg(DIM) };
    let shuffle = playback.options.shuffle;
    right.button(
        format!(" ⇄ {} ", if shuffle { "on" } else { "off" }),
        on(shuffle),
        Hit::Shuffle,
    );
    let repeat = playback.options.repeat;
    right.button(
        format!(
            " ↻ {} ",
            match repeat {
                RepeatMode::Off => "off",
                RepeatMode::Context => "all",
                RepeatMode::Track => "one",
            }
        ),
        on(repeat != RepeatMode::Off),
        Hit::Repeat,
    );
    right.text("  vol ", fg(DIM));
    let volume_start = right.width;
    let volume = playback.volume.unwrap_or(0).min(100);
    let lit = (u16::from(volume) * VOLUME_CELLS + 50) / 100;
    right.text("▮".repeat(usize::from(lit)), fg(ACCENT));
    right.text("▯".repeat(usize::from(VOLUME_CELLS - lit)), fg(RULE));
    right.hits.push((volume_start, VOLUME_CELLS, Hit::Volume));
    right.text(
        match playback.volume {
            Some(volume) => format!(" {volume:>3}  "),
            None => "   –  ".to_string(),
        },
        fg(FG),
    );
    let left_area = if area.width >= 70 {
        right.render_right(frame, area, &mut ui.regions)
    } else {
        area
    };

    let mut left = Strip::default();
    left.text("  ", fg(DIM));
    left.button(" ◀◀ ", fg(FG), Hit::Previous);
    left.text(" ", fg(DIM));
    let toggle = if playback.status.is_active() {
        " ❚❚ "
    } else {
        " ▶  "
    };
    left.button(
        toggle,
        Style::new().fg(BG).bg(ACCENT).add_modifier(Modifier::BOLD),
        Hit::Toggle,
    );
    left.text(" ", fg(DIM));
    left.button(" ▶▶ ", fg(FG), Hit::Next);
    left.text("   ", fg(DIM));
    match &playback.track {
        Some(track) => {
            left.text(clean(track.display_name()), bold(FG));
            let mut by = clean(&track.artist_line());
            if let Some(album) = track.album.as_ref().and_then(|a| a.name.as_deref()) {
                if !by.is_empty() {
                    by.push_str(" — ");
                }
                by.push_str(&clean(album));
            }
            if !by.is_empty() {
                left.text(format!("   {by}"), fg(DIM));
            }
            if playback.status == PlaybackStatus::Buffering {
                left.text("   buffering…", fg(DIM));
            }
        }
        None => {
            left.text("Nothing playing", fg(DIM));
        }
    }
    left.render(
        frame,
        Rect::new(
            left_area.x,
            left_area.y,
            left_area.width.saturating_sub(1),
            left_area.height,
        ),
        &mut ui.regions,
    );
}

/// The one-line footer: the most pressing message, else the key hints.
fn draw_footer(frame: &mut Frame, area: Rect, ui: &Ui, state: &AppState, now_ms: u64) {
    let (text, color) = if let Some(error) = &state.last_error {
        (format!("{error}  (Esc to dismiss)"), ERROR)
    } else if let Some(notice) = &ui.notice {
        (notice.clone(), WARN)
    } else if let Some(until) = state.library.quota_until_ms.filter(|until| *until > now_ms) {
        (
            format!(
                "Spotify API quota exceeded; search and lists are paused for {}s. Playback is unaffected.",
                (until - now_ms).div_ceil(1000)
            ),
            WARN,
        )
    } else if state.auth == AuthState::LoggedOut {
        (
            "Not logged in to the Web API — run sp-cli login for search and playlists.".into(),
            WARN,
        )
    } else if state.auth == AuthState::NeedsReauth {
        (
            "The Spotify session expired — run sp-cli login again.".into(),
            WARN,
        )
    } else if let Some(days) = state
        .soloist_expires_in_days(now_ms)
        .filter(|days| *days <= EXPIRY_WARNING_DAYS)
    {
        (
            format!("The soloist build expires in {days} day(s) — download a new one."),
            WARN,
        )
    } else if let AuthState::LoggedIn {
        refresh_expires_in_days: Some(days),
    } = state.auth
    {
        (
            format!("The Web API login expires in {days} day(s) — run sp-cli login to renew."),
            WARN,
        )
    } else if ui.mode == Mode::SearchInput {
        ("Enter search   Esc cancel".into(), DIM)
    } else {
        (
            "? keys   / search   Space play/pause   Tab switch list   z compact   q quit".into(),
            Color::Rgb(84, 91, 104),
        )
    };
    frame.render_widget(Paragraph::new(format!("  {text}")).style(fg(color)), area);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let height = u16::try_from(HELP.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let popup = area.centered(Constraint::Length(76), Constraint::Length(height));
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(keys, what)| {
            Line::from(vec![
                Span::styled(format!("  {keys:<14}"), fg(ACCENT)),
                Span::styled(*what, fg(FG)),
            ])
        })
        .collect();
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(BG)).block(
            Block::bordered()
                .border_style(fg(RULE))
                .title(Span::styled(" Keys and mouse — any key closes ", fg(DIM))),
        ),
        popup,
    );
}

/// Draws one frame and records its clickable regions in `ui.regions`.
/// `now_ms` is the wall clock used for the progress bar.
pub fn draw(frame: &mut Frame, ui: &mut Ui, state: &AppState, now_ms: u64) {
    ui.clamp(state);
    ui.regions.clear();
    let area = frame.area();
    frame.render_widget(Block::new().style(Style::new().bg(BG).fg(FG)), area);
    let [
        tabs,
        top_rule,
        body,
        bottom_rule,
        scrubber,
        transport,
        footer,
    ] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_tabs(frame, tabs, ui, state);
    rule(frame, top_rule);

    if body.width >= TWO_PANE_MIN_WIDTH {
        let [sidebar, divider, main] = Layout::horizontal([
            Constraint::Length(if body.width >= WIDE_MIN_WIDTH {
                WIDE_SIDEBAR_WIDTH
            } else {
                SIDEBAR_WIDTH
            }),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(body);
        draw_sidebar(frame, sidebar, ui, state);
        frame.render_widget(
            Paragraph::new(vec![Line::from("│"); usize::from(divider.height)]).style(fg(RULE)),
            divider,
        );
        draw_main(frame, main, ui, state, now_ms);
    } else if ui.focus == Focus::Sidebar {
        draw_sidebar(frame, body, ui, state);
    } else {
        draw_main(frame, body, ui, state, now_ms);
    }

    rule(frame, bottom_rule);
    draw_scrubber(frame, scrubber, ui, state, now_ms);
    draw_transport(frame, transport, ui, state);
    draw_footer(frame, footer, ui, state, now_ms);
    if ui.help {
        draw_help(frame, area);
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use sp_core::{AppCommand, DeviceInfo, Playback, PositionAnchor, Track};

    use super::*;
    use crate::ui::tests::sample_state;

    fn screen(ui: &mut Ui, state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw(frame, ui, state, 4_000))
            .unwrap();
        terminal.backend().to_string()
    }

    fn playing(mut state: AppState) -> AppState {
        state.soloist = SoloistStatus::Connected;
        state.device = Some(DeviceInfo {
            logged_in: true,
            is_active: true,
            device_name: "spotify-rust".into(),
        });
        state.playback = Playback {
            status: PlaybackStatus::Playing,
            track: Some(Track {
                uri: "spotify:track:c1".into(),
                name: Some("Now Song".into()),
                duration_ms: Some(120_000),
                ..Default::default()
            }),
            anchor: Some(PositionAnchor {
                position_ms: 60_000,
                timestamp_ms: 1_000,
                speed: 1.0,
            }),
            volume: Some(40),
            ..Default::default()
        };
        state
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// The rectangle a hit was drawn at in the last frame.
    fn rect_of(ui: &Ui, hit: Hit) -> Rect {
        ui.regions
            .iter()
            .rev()
            .find(|region| region.hit == hit)
            .unwrap_or_else(|| panic!("{hit:?} is not on screen"))
            .rect
    }

    fn click(ui: &mut Ui, state: &AppState, hit: Hit, at_ms: u64) -> Vec<AppCommand> {
        let rect = rect_of(ui, hit);
        ui.on_mouse(
            mouse(MouseEventKind::Down(MouseButton::Left), rect.x, rect.y),
            state,
            at_ms,
        )
    }

    #[test]
    fn the_library_tab_shows_the_open_playlist_and_the_player() {
        let state = playing(sample_state());
        let mut ui = Ui::default();
        let text = screen(&mut ui, &state, 132, 30);
        for expected in [
            "Library",
            "Devices",
            "PLAYLISTS",
            "playlist p1",
            "Open playlist",
            "8 of 30 tracks",
            "▶ Play",
            "track c0",
            "an album",
            "1:01",
            "◉ spotify-rust",
            "Now Song",
            // 60 s at the anchor plus 3 s of wall clock.
            "1:03",
            "2:00",
            "vol",
            "? keys",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        // The playing track is marked, and rows take two lines: the artist
        // sits under the title.
        let lines: Vec<&str> = text.lines().collect();
        let marked = lines.iter().position(|l| l.contains("track c1")).unwrap();
        assert!(lines[marked].contains('▶'), "{}", lines[marked]);
        assert!(
            lines[marked + 1].contains("someone"),
            "{}",
            lines[marked + 1]
        );

        // Compact rows put the artist beside the title and fit twice as many.
        ui.compact = true;
        let compact = screen(&mut ui, &state, 132, 30);
        let line = compact.lines().find(|l| l.contains("track c1")).unwrap();
        assert!(line.contains("someone"), "{line}");
    }

    #[test]
    fn the_other_tabs_and_missing_lists_render() {
        let mut state = sample_state();
        let mut ui = Ui {
            tab: Tab::Search,
            ..Ui::default()
        };
        let text = screen(&mut ui, &state, 120, 30);
        for expected in ["⌕ q", "TRACKS", "ALBUMS", "ARTISTS", "album al"] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        ui.tab = Tab::Queue;
        assert!(screen(&mut ui, &state, 120, 30).contains("queued 1"));
        ui.tab = Tab::Lyrics;
        // Nothing playing: no lyrics to show for anything.
        assert!(screen(&mut ui, &state, 120, 30).contains("Nothing is playing"));
        // At 1:03 the second line is being sung; the third is still ahead.
        let text = screen(&mut ui, &playing(state.clone()), 120, 30);
        for expected in [
            "follows the music",
            "first line",
            "second line",
            "third line",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        ui.tab = Tab::Devices;
        let text = screen(&mut ui, &state, 120, 30);
        for expected in ["Kitchen", "Speaker", "playing here", "vol 40"] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }

        ui.tab = Tab::Search;
        state.library.search = Load::Failed("boom happened".into());
        state.library.playlists = Load::Loading;
        state.last_error = Some("engine said no".into());
        let text = screen(&mut ui, &state, 120, 30);
        for expected in [
            "boom happened",
            "Loading your library…",
            "engine said no",
            "Nothing playing",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn the_prompt_help_and_tiny_screens_render() {
        let state = sample_state();
        let mut ui = Ui {
            tab: Tab::Search,
            mode: Mode::SearchInput,
            input: "daft".into(),
            ..Ui::default()
        };
        assert!(screen(&mut ui, &state, 100, 20).contains("⌕ daft"));
        ui.mode = Mode::Normal;
        ui.help = true;
        assert!(screen(&mut ui, &state, 100, 30).contains("add the selected track"));
        ui.help = false;
        // Narrow: only the focused list is shown; nothing panics when tiny.
        ui.tab = Tab::Library;
        let text = screen(&mut ui, &state, 60, 14);
        assert!(text.contains("PLAYLISTS") && !text.contains("Open playlist"));
        ui.focus = Focus::Main;
        let text = screen(&mut ui, &state, 60, 14);
        assert!(!text.contains("PLAYLISTS") && text.contains("Open playlist"));
        for (width, height) in [(1, 1), (3, 2), (10, 4), (20, 6), (40, 8)] {
            screen(&mut ui, &state, width, height);
        }
        // A selection past the end of every list is pulled back in.
        ui.sidebar_sel = 500;
        screen(&mut ui, &AppState::default(), 100, 20);
        assert_eq!(ui.sidebar_sel, 0);
    }

    #[test]
    fn a_long_list_scrolls_to_keep_the_selection_on_screen() {
        let state = sample_state();
        let mut ui = Ui {
            focus: Focus::Main,
            library_sel: 7,
            ..Ui::default()
        };
        // 14 rows: 7 for chrome and the header leave room for 3 two-line rows.
        let text = screen(&mut ui, &state, 100, 14);
        assert!(
            text.contains("track c7") && !text.contains("track c0"),
            "{text}"
        );
        assert_eq!(ui.offsets.library, 5);
        ui.library_sel = 0;
        let text = screen(&mut ui, &state, 100, 14);
        assert!(
            text.contains("track c0") && !text.contains("track c7"),
            "{text}"
        );
    }

    #[test]
    fn clicks_select_and_double_clicks_activate() {
        let state = playing(sample_state());
        let mut ui = Ui::default();
        screen(&mut ui, &state, 132, 30);

        // One click on a track selects it and moves the focus there.
        assert!(click(&mut ui, &state, Hit::Row(2), 1_000).is_empty());
        assert_eq!((ui.focus, ui.library_sel), (Focus::Main, 2));
        // A second one soon after plays it; a third starts over.
        assert_eq!(
            click(&mut ui, &state, Hit::Row(2), 1_200),
            vec![AppCommand::Play {
                uri: "spotify:track:c2".into()
            }]
        );
        assert!(click(&mut ui, &state, Hit::Row(2), 1_300).is_empty());
        // Two slow clicks are two selections.
        assert!(click(&mut ui, &state, Hit::Row(1), 5_000).is_empty());
        assert!(click(&mut ui, &state, Hit::Row(1), 9_000).is_empty());

        // The selected row shows a "+" that queues it; so does a right click.
        screen(&mut ui, &state, 132, 30);
        assert_eq!(
            click(&mut ui, &state, Hit::AddRow(1), 10_000),
            vec![AppCommand::AddToQueue {
                uri: "spotify:track:c1".into()
            }]
        );
        let row = rect_of(&ui, Hit::Row(0));
        assert_eq!(
            ui.on_mouse(
                mouse(MouseEventKind::Down(MouseButton::Right), row.x + 8, row.y),
                &state,
                11_000
            ),
            vec![AppCommand::AddToQueue {
                uri: "spotify:track:c0".into()
            }]
        );

        // A double click on a playlist in the sidebar opens it.
        assert!(click(&mut ui, &state, Hit::Sidebar(2), 20_000).is_empty());
        assert_eq!(ui.focus, Focus::Sidebar);
        assert_eq!(
            click(&mut ui, &state, Hit::Sidebar(2), 20_100),
            vec![AppCommand::OpenCollection {
                uri: "spotify:playlist:p2".into()
            }]
        );
    }

    #[test]
    fn buttons_tabs_and_bars_respond_to_the_mouse() {
        let state = playing(sample_state());
        let mut ui = Ui::default();
        screen(&mut ui, &state, 132, 30);
        for (hit, expected) in [
            (Hit::Toggle, AppCommand::TogglePlayPause),
            (Hit::Next, AppCommand::Next),
            (Hit::Previous, AppCommand::Previous),
            (Hit::Repeat, AppCommand::CycleRepeat),
            (Hit::Shuffle, AppCommand::ToggleShuffle),
            (
                Hit::PlayOpen,
                AppCommand::Play {
                    uri: "spotify:playlist:open".into(),
                },
            ),
        ] {
            assert_eq!(click(&mut ui, &state, hit, 0), vec![expected], "{hit:?}");
        }

        // Volume: the left end is 0, the right end 100; the wheel nudges it.
        let volume = rect_of(&ui, Hit::Volume);
        let press =
            |ui: &mut Ui, kind, column| ui.on_mouse(mouse(kind, column, volume.y), &state, 0);
        let left = MouseEventKind::Down(MouseButton::Left);
        assert_eq!(
            press(&mut ui, left, volume.x),
            vec![AppCommand::SetVolume { volume: 0 }]
        );
        assert_eq!(
            press(&mut ui, left, volume.right() - 1),
            vec![AppCommand::SetVolume { volume: 100 }]
        );
        assert_eq!(
            press(&mut ui, MouseEventKind::ScrollUp, volume.x),
            vec![AppCommand::AdjustVolume { delta: 5 }]
        );

        // Scrubbing: nothing is sent until the button is released, so a drag
        // is one seek, to where it ended.
        let bar = rect_of(&ui, Hit::Seek);
        assert!(press_at(&mut ui, &state, left, bar.x, bar.y).is_empty());
        assert_eq!(ui.scrub_ms, Some(0));
        let drag = MouseEventKind::Drag(MouseButton::Left);
        assert!(press_at(&mut ui, &state, drag, bar.right() - 1, bar.y + 3).is_empty());
        assert_eq!(ui.scrub_ms, Some(120_000));
        assert_eq!(
            press_at(&mut ui, &state, MouseEventKind::Up(MouseButton::Left), 0, 0),
            vec![AppCommand::Seek {
                position_ms: 120_000
            }]
        );
        assert_eq!(ui.scrub_ms, None);

        // Tabs: Devices loads the list, Search opens the prompt, and a click
        // elsewhere leaves it.
        assert_eq!(
            click(&mut ui, &state, Hit::Tab(Tab::Devices), 0),
            vec![AppCommand::LoadDevices]
        );
        assert_eq!(ui.tab, Tab::Devices);
        screen(&mut ui, &state, 132, 30);
        assert!(click(&mut ui, &state, Hit::Row(1), 30_000).is_empty());
        assert_eq!(
            click(&mut ui, &state, Hit::Row(1), 30_100),
            vec![AppCommand::TransferPlayback {
                device_id: "dev-b".into()
            }]
        );
        assert!(click(&mut ui, &state, Hit::Tab(Tab::Search), 0).is_empty());
        assert_eq!((ui.tab, ui.mode), (Tab::Search, Mode::SearchInput));
        screen(&mut ui, &state, 132, 30);
        click(&mut ui, &state, Hit::Tab(Tab::Queue), 0);
        assert_eq!((ui.tab, ui.mode), (Tab::Queue, Mode::Normal));
        click(&mut ui, &state, Hit::Compact, 0);
        assert!(ui.compact);
        click(&mut ui, &state, Hit::Help, 0);
        assert!(ui.help);
    }

    fn press_at(
        ui: &mut Ui,
        state: &AppState,
        kind: MouseEventKind,
        column: u16,
        row: u16,
    ) -> Vec<AppCommand> {
        ui.on_mouse(mouse(kind, column, row), state, 0)
    }

    #[test]
    fn the_wheel_scrolls_the_list_under_the_pointer() {
        let state = sample_state();
        let mut ui = Ui::default();
        screen(&mut ui, &state, 132, 30);
        let row = rect_of(&ui, Hit::Row(0));
        let commands = press_at(
            &mut ui,
            &state,
            MouseEventKind::ScrollDown,
            row.x + 4,
            row.y,
        );
        // Three rows down in the main list, focus left where it was; row 3 of
        // 8 is close enough to the end to ask for the next page.
        assert_eq!(commands, vec![AppCommand::LoadMoreCollection]);
        assert_eq!((ui.library_sel, ui.focus), (3, Focus::Sidebar));
        let side = rect_of(&ui, Hit::SidebarArea);
        press_at(
            &mut ui,
            &state,
            MouseEventKind::ScrollDown,
            side.x + 1,
            side.bottom() - 1,
        );
        // Liked songs and two playlists: three rows down stops at the last.
        assert_eq!(ui.sidebar_sel, 2);
        press_at(
            &mut ui,
            &state,
            MouseEventKind::ScrollUp,
            side.x + 1,
            side.bottom() - 1,
        );
        assert_eq!(ui.sidebar_sel, 0);
    }

    /// Writes the screen as a web page to `target/sp-tui-shots/tui.html`, for
    /// the picture in the README. Made-up names and a made-up cover; only run
    /// when `SP_TUI_SHOT` is set.
    #[test]
    fn tui_shot() {
        use ratatui::style::{Color, Modifier};
        if std::env::var_os("SP_TUI_SHOT").is_none() {
            return;
        }
        let named = |kind: EntityKind, n: usize, name: &str, detail: &str| MediaItem {
            uri: format!("spotify:{}:{n}", kind.as_str()),
            kind,
            name: name.into(),
            detail: detail.into(),
            album: (kind == EntityKind::Track).then(|| "Afterhours Atlas".to_string()),
            duration_ms: (kind == EntityKind::Track).then_some(181_000 + n as u64 * 7_000),
            ..Default::default()
        };
        let tracks: Vec<MediaItem> = [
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
            "Low Sun, High Windows",
            "Postcards from the Overpass",
        ]
        .iter()
        .enumerate()
        .map(|(n, name)| named(EntityKind::Track, n, name, "Kessler & Vane"))
        .collect();
        let mut state = playing(AppState::default());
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
            .map(|(n, name)| named(EntityKind::Playlist, n, name, "me"))
            .collect(),
        );
        state.library.albums = Load::Ready(vec![
            named(EntityKind::Album, 0, "Low Tide Signals", "Mira Solen"),
            named(EntityKind::Album, 1, "Afterhours Atlas", "Kessler & Vane"),
        ]);
        state.library.artists = Load::Ready(vec![
            named(EntityKind::Artist, 0, "Mira Solen", ""),
            named(EntityKind::Artist, 1, "Kessler & Vane", ""),
        ]);
        state.library.collection = Load::Ready(Collection {
            uri: "spotify:playlist:0".into(),
            kind: EntityKind::Playlist,
            name: "Night Drive".into(),
            detail: "me".into(),
            items: tracks.clone(),
            total: Some(48),
            ..Default::default()
        });
        if let Some(track) = &mut state.playback.track {
            track.uri = "spotify:track:2".into();
            track.name = Some("Night Drive (Reprise)".into());
            track.duration_ms = Some(301_000);
            track.artists = vec![sp_core::EntityRef {
                uri: "spotify:artist:1".into(),
                name: Some("Kessler & Vane".into()),
            }];
        }
        state.playback.anchor = Some(PositionAnchor {
            position_ms: 134_000,
            timestamp_ms: 4_000,
            speed: 1.0,
        });
        state.queue.upcoming = tracks[3..6]
            .iter()
            .map(|t| sp_core::QueueItem {
                track: Track {
                    uri: t.uri.clone(),
                    name: Some(t.name.clone()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect();
        // A made-up cover: a slope of two colours with a soft disc.
        let picture = image::RgbImage::from_fn(256, 256, |x, y| {
            let (u, v) = (x as f32 / 256.0, y as f32 / 256.0);
            let t = u * 0.45 + v * 0.55;
            let mix = |a: f32, b: f32| a + (b - a) * t;
            let mut c = [mix(214.0, 60.0), mix(96.0, 72.0), mix(52.0, 30.0)];
            for (cx, cy, r, tone) in [
                (0.68, 0.62, 0.30, [220.0, 130.0, 150.0]),
                (0.62, 0.40, 0.17, [230.0, 150.0, 110.0]),
            ] {
                let d = ((u - cx) * (u - cx) + (v - cy) * (v - cy)).sqrt();
                let a = ((r - d) / 0.02_f32).clamp(0.0, 1.0) * 0.45;
                for i in 0..3 {
                    c[i] += (tone[i] - c[i]) * a;
                }
            }
            image::Rgb([c[0] as u8, c[1] as u8, c[2] as u8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut ui = Ui {
            cover: Some(crate::cover::decode("made-up", png.get_ref()).unwrap()),
            ..Ui::default()
        };
        let (width, height) = (140, 44);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw(frame, &mut ui, &state, 4_000))
            .unwrap();
        let css = |color: Color, fallback: &str| match color {
            Color::Rgb(r, g, b) => format!("rgb({r},{g},{b})"),
            Color::Black => "#0b0c10".into(),
            Color::Red | Color::LightRed => "#f0736a".into(),
            Color::Green | Color::LightGreen => "#7fd88f".into(),
            Color::Yellow | Color::LightYellow => "#e6c66b".into(),
            Color::Blue | Color::LightBlue => "#8ab4ff".into(),
            Color::Magenta | Color::LightMagenta => "#c79bf2".into(),
            Color::Cyan | Color::LightCyan => "#6fd3e0".into(),
            Color::Gray => "#b8bcc8".into(),
            Color::DarkGray => "#6b7080".into(),
            Color::White => "#f2f3f7".into(),
            Color::Indexed(n) if n >= 232 => {
                let level = 8 + u16::from(n - 232) * 10;
                format!("rgb({level},{level},{level})")
            }
            Color::Indexed(n) if n >= 16 => {
                let n = n - 16;
                let level = |v: u8| if v == 0 { 0 } else { 55 + u16::from(v) * 40 };
                format!(
                    "rgb({},{},{})",
                    level(n / 36),
                    level(n / 6 % 6),
                    level(n % 6)
                )
            }
            _ => fallback.into(),
        };
        let buffer = terminal.backend().buffer();
        let mut page = String::from(
            "<!doctype html><meta charset=utf-8><style>body{margin:0;background:#0b0c10}\
             pre{margin:0;padding:14px 16px;display:inline-block;background:#0b0c10;\
             font:15px/18px Menlo,'DejaVu Sans Mono',monospace;color:#d6d9e0}\
             span{display:inline-block;width:1ch;height:18px;vertical-align:top}\
             </style><pre id=screen>",
        );
        for y in 0..height {
            for x in 0..width {
                let cell = &buffer[(x, y)];
                let style = cell.style();
                let (mut fg, mut bg) = (
                    css(style.fg.unwrap_or(Color::Reset), "#d6d9e0"),
                    css(style.bg.unwrap_or(Color::Reset), "transparent"),
                );
                if style.add_modifier.contains(Modifier::REVERSED) {
                    std::mem::swap(&mut fg, &mut bg);
                    if fg == "transparent" {
                        fg = "#0b0c10".into();
                    }
                }
                let mut extra = String::new();
                if style.add_modifier.contains(Modifier::BOLD) {
                    extra.push_str(";font-weight:700");
                }
                if style.add_modifier.contains(Modifier::DIM) {
                    extra.push_str(";opacity:.6");
                }
                let symbol = match cell.symbol() {
                    "<" => "&lt;".to_string(),
                    "&" => "&amp;".to_string(),
                    other => other.to_string(),
                };
                page.push_str(&format!(
                    "<span style=\"color:{fg};background:{bg}{extra}\">{symbol}</span>"
                ));
            }
            page.push('\n');
        }
        page.push_str("</pre>");
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/sp-tui-shots");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tui.html"), page).unwrap();
    }

    #[test]
    fn the_cover_is_drawn_in_the_largest_size_that_fits() {
        let state = sample_state();
        let cell = crate::ui::CoverCell {
            glyph: '▚',
            foreground: [200, 0, 0],
            background: [0, 0, 200],
        };
        let grid = |size: crate::cover::Size| {
            vec![vec![cell; usize::from(size.columns)]; usize::from(size.rows)]
        };
        let (large, small) = (crate::cover::LARGE, crate::cover::SMALL);
        let mut ui = Ui {
            cover: Some(crate::ui::Cover {
                url: "u".into(),
                large: grid(large),
                small: grid(small),
            }),
            ..Ui::default()
        };
        let cells = |text: String| text.matches('▚').count();
        let count = |size: crate::cover::Size| usize::from(size.columns * size.rows);
        // Wide and tall: the 32 x 16 cover, with the library still listed.
        let roomy = screen(&mut ui, &state, 140, 44);
        assert!(roomy.contains("playlist p2"));
        assert_eq!(cells(roomy), count(large));
        // Narrower than the wide sidebar needs, or too short for 16 rows.
        assert_eq!(cells(screen(&mut ui, &state, 110, 44)), count(small));
        assert_eq!(cells(screen(&mut ui, &state, 140, 34)), count(small));
        // Too short for either: the list keeps the space.
        assert_eq!(cells(screen(&mut ui, &state, 140, 24)), 0);

        // Drawing stays cheap: a full frame with the large cover, many times.
        let started = std::time::Instant::now();
        for _ in 0..200 {
            screen(&mut ui, &state, 140, 44);
        }
        let per_frame = started.elapsed() / 200;
        println!("frame with the large cover: {per_frame:?}");
        assert!(
            // About 1 ms optimised and 11 ms unoptimised where this was
            // written; loose, so that a slow CI runner passes.
            per_frame < std::time::Duration::from_millis(250),
            "{per_frame:?}"
        );
    }

    #[test]
    fn sidebar_headings_show_counts_fold_on_click_and_long_lists_show_arrows() {
        let mut state = sample_state();
        state.library.playlists = Load::Ready(
            (0..40)
                .map(|i| crate::ui::tests::item(EntityKind::Playlist, &format!("p{i}")))
                .collect(),
        );
        state.library.albums = Load::Ready(vec![crate::ui::tests::item(EntityKind::Album, "a1")]);
        let mut ui = Ui::default();
        let text = screen(&mut ui, &state, 120, 30);
        // Forty playlists do not fit: the albums are below, and an arrow says so.
        assert!(
            text.contains("▾ PLAYLISTS  40") && !text.contains("ALBUMS"),
            "{text}"
        );
        assert!(text.contains('↓') && !text.contains('↑'), "{text}");
        // A click on the heading folds the playlists and the albums appear.
        assert!(click(&mut ui, &state, Hit::Section(SideKind::Playlist), 0).is_empty());
        let text = screen(&mut ui, &state, 120, 30);
        for expected in ["▸ PLAYLISTS  40", "▾ ALBUMS  1", "album a1"] {
            assert!(
                text.contains(expected),
                "missing {expected:?} in:
{text}"
            );
        }
        assert!(
            !text.contains("playlist p3") && !text.contains('↓'),
            "{text}"
        );
        // The row under the pointer is the album now, and opens as one.
        click(&mut ui, &state, Hit::Sidebar(1), 5_000);
        assert_eq!(
            click(&mut ui, &state, Hit::Sidebar(1), 5_100),
            vec![AppCommand::OpenCollection {
                uri: "spotify:album:a1".into()
            }]
        );
        // Scrolled down, the top shows that there is more above.
        ui.collapsed.clear();
        ui.focus = Focus::Sidebar;
        ui.sidebar_sel = 40;
        assert!(screen(&mut ui, &state, 120, 30).contains('↑'));
    }

    #[test]
    fn emoji_sequences_are_reduced_to_their_base_characters() {
        assert_eq!(clean("a\u{26A1}\u{FE0F} b"), "a\u{26A1} b");
        assert_eq!(
            clean("x\u{1F468}\u{200D}\u{1F469}y\tz\n"),
            "x\u{1F468}\u{1F469}yz"
        );
    }
}
