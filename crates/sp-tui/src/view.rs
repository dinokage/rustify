//! Drawing. Reads [`AppState`] and [`Ui`]; decides nothing.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, LineGauge, Paragraph, Row, Table, TableState, Wrap};
use sp_core::{
    AppState, AuthState, Collection, EntityKind, Load, MediaItem, PlaybackStatus, RepeatMode,
    SearchResults, SoloistStatus,
};

use crate::ui::{MainView, Mode, Pane, Ui};

const ACCENT: Color = Color::Green;
const DIM: Color = Color::DarkGray;
/// Days left at which the Soloist build expiry is shown.
const EXPIRY_WARNING_DAYS: u32 = 14;

const HELP: &[(&str, &str)] = &[
    ("Tab / 1 2 3", "switch pane"),
    ("j k / arrows", "move"),
    ("g G PgUp PgDn", "jump"),
    ("Enter", "open a playlist, album or artist; play a track"),
    (
        "p",
        "play the selected item (a playlist or album as a whole)",
    ),
    ("P", "play the open playlist or album from the start"),
    ("a", "add the selected track to the queue"),
    ("/", "search"),
    (
        "Backspace",
        "switch between search results and the open list",
    ),
    ("Space", "play / pause"),
    ("n b", "next / previous"),
    ("Left Right", "seek 5 s"),
    ("+ -", "volume"),
    ("s r", "shuffle / repeat"),
    ("d", "make this the active device"),
    ("R", "reload playlists"),
    ("Esc", "dismiss an error"),
    ("q", "quit (playback continues)"),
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
        .filter(|c| !matches!(c, '️' | '︎' | '‍') && !c.is_control())
        .collect()
}

fn pane_block(title: String, focused: bool) -> Block<'static> {
    let style = if focused {
        Style::new().fg(ACCENT)
    } else {
        Style::new().fg(DIM)
    };
    Block::bordered().title(clean(&title)).border_style(style)
}

fn highlight(focused: bool) -> Style {
    if focused {
        Style::new().bg(ACCENT).fg(Color::Black)
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    }
}

/// A message filling a pane in place of its list.
fn message(frame: &mut Frame, area: Rect, block: Block<'static>, text: &str, style: Style) {
    frame.render_widget(
        Paragraph::new(text.to_string())
            .style(style)
            .wrap(Wrap { trim: true })
            .block(block),
        area,
    );
}

/// Renders the pane's list, or the reason there is none. Returns whether the
/// list itself was drawn.
fn load_message<T>(
    frame: &mut Frame,
    area: Rect,
    block: &Block<'static>,
    load: &Load<T>,
    idle: &str,
) -> bool {
    let (text, style) = match load {
        Load::Ready(_) => return false,
        Load::Idle => (idle.to_string(), Style::new().fg(DIM)),
        Load::Loading => ("Loading…".to_string(), Style::new().fg(DIM)),
        Load::Failed(reason) => (reason.clone(), Style::new().fg(Color::Red)),
    };
    message(frame, area, block.clone(), &text, style);
    true
}

fn marker(item_uri: &str, state: &AppState) -> &'static str {
    let playing = state
        .playback
        .track
        .as_ref()
        .is_some_and(|t| t.uri == item_uri);
    if playing { "▶" } else { " " }
}

fn item_row<'a>(item: &'a MediaItem, state: &AppState) -> Row<'a> {
    Row::new([
        Cell::from(marker(&item.uri, state)).style(Style::new().fg(ACCENT)),
        Cell::from(clean(&item.name)),
        Cell::from(clean(&item.detail)).style(Style::new().fg(DIM)),
        Cell::from(item.duration_ms.map(clock).unwrap_or_default()).style(Style::new().fg(DIM)),
    ])
}

const ITEM_WIDTHS: [Constraint; 4] = [
    Constraint::Length(1),
    Constraint::Fill(3),
    Constraint::Fill(2),
    Constraint::Length(7),
];

fn table<'a>(
    rows: Vec<Row<'a>>,
    widths: &[Constraint],
    block: Block<'static>,
    focused: bool,
) -> Table<'a> {
    Table::new(rows, widths.iter().copied())
        .block(block)
        .column_spacing(1)
        .row_highlight_style(highlight(focused))
}

/// Draws a list and remembers its scroll position for the next frame.
fn render_table(
    frame: &mut Frame,
    area: Rect,
    table: Table<'_>,
    selected: Option<usize>,
    offset: &mut usize,
) {
    let mut table_state = TableState::default()
        .with_offset(*offset)
        .with_selected(selected);
    frame.render_stateful_widget(table, area, &mut table_state);
    *offset = table_state.offset();
}

fn draw_playlists(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState) {
    let focused = ui.focus == Pane::Playlists;
    let block = pane_block(" Playlists ".into(), focused);
    let playlists = &state.library.playlists;
    if load_message(frame, area, &block, playlists, "No playlists loaded.") {
        return;
    }
    let Some(items) = playlists.ready() else {
        return;
    };
    let rows = items
        .iter()
        .map(|p| Row::new([Cell::from(clean(&p.name))]))
        .collect();
    render_table(
        frame,
        area,
        table(rows, &[Constraint::Fill(1)], block, focused),
        (!items.is_empty()).then_some(ui.playlists_sel),
        &mut ui.offsets.playlists,
    );
}

fn heading(title: &'static str) -> Row<'static> {
    Row::new([
        Cell::from(""),
        Cell::from(title).style(Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
    ])
}

fn draw_search(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState, focused: bool) {
    let library = &state.library;
    let title = if library.search_query.is_empty() {
        " Search ".to_string()
    } else {
        format!(" Search: {} ", library.search_query)
    };
    let block = pane_block(title, focused);
    if load_message(
        frame,
        area,
        &block,
        &library.search,
        "Press / to search. Press ? for all keys.",
    ) {
        return;
    }
    let Some(results) = library.search.ready() else {
        return;
    };
    if results.is_empty() {
        message(frame, area, block, "Nothing found.", Style::new().fg(DIM));
        return;
    }
    let (rows, selected_row) = search_rows(results, ui.search_sel, state);
    render_table(
        frame,
        area,
        table(rows, &ITEM_WIDTHS, block, focused),
        selected_row,
        &mut ui.offsets.search,
    );
}

/// Table rows with section headings, and the row the `selected`-th item is on.
fn search_rows<'a>(
    results: &'a SearchResults,
    selected: usize,
    state: &AppState,
) -> (Vec<Row<'a>>, Option<usize>) {
    let sections: [(&'static str, &'a [MediaItem]); 4] = [
        ("Tracks", &results.tracks),
        ("Albums", &results.albums),
        ("Artists", &results.artists),
        ("Playlists", &results.playlists),
    ];
    let mut rows = Vec::new();
    let mut selected_row = None;
    let mut index = 0;
    for (title, items) in sections {
        if items.is_empty() {
            continue;
        }
        rows.push(heading(title));
        for item in items {
            if index == selected {
                selected_row = Some(rows.len());
            }
            rows.push(item_row(item, state));
            index += 1;
        }
    }
    (rows, selected_row)
}

fn collection_title(collection: &Collection) -> String {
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
        ", loading…"
    } else {
        ""
    };
    if collection.detail.is_empty() {
        format!(" {} ({count}{more}) ", collection.name)
    } else {
        format!(
            " {} — {} ({count}{more}) ",
            collection.name, collection.detail
        )
    }
}

fn draw_collection(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState, focused: bool) {
    let load = &state.library.collection;
    let title = load
        .ready()
        .map_or_else(|| " Nothing open ".to_string(), collection_title);
    let block = pane_block(title, focused);
    if load_message(
        frame,
        area,
        &block,
        load,
        "Open a playlist from the left pane, or an album or artist from a search.",
    ) {
        return;
    }
    let Some(collection) = load.ready() else {
        return;
    };
    if collection.items.is_empty() {
        message(frame, area, block, "Empty.", Style::new().fg(DIM));
        return;
    }
    let rows = collection
        .items
        .iter()
        .map(|item| item_row(item, state))
        .collect();
    render_table(
        frame,
        area,
        table(rows, &ITEM_WIDTHS, block, focused),
        Some(ui.collection_sel),
        &mut ui.offsets.collection,
    );
}

fn draw_queue(frame: &mut Frame, area: Rect, ui: &mut Ui, state: &AppState) {
    let focused = ui.focus == Pane::Queue;
    let upcoming = &state.queue.upcoming;
    let block = pane_block(format!(" Queue ({}) ", upcoming.len()), focused);
    if upcoming.is_empty() {
        message(frame, area, block, "Nothing queued.", Style::new().fg(DIM));
        return;
    }
    let rows = upcoming
        .iter()
        .map(|entry| {
            Row::new([
                Cell::from(clean(entry.track.display_name())),
                Cell::from(clean(&entry.track.artist_line())).style(Style::new().fg(DIM)),
            ])
        })
        .collect();
    render_table(
        frame,
        area,
        table(
            rows,
            &[Constraint::Fill(3), Constraint::Fill(2)],
            block,
            focused,
        ),
        Some(ui.queue_sel),
        &mut ui.offsets.queue,
    );
}

fn soloist_label(status: &SoloistStatus) -> String {
    match status {
        SoloistStatus::Disconnected => "soloist disconnected".into(),
        SoloistStatus::Connecting => "connecting to soloist…".into(),
        SoloistStatus::Connected => "connected".into(),
        SoloistStatus::Reconnecting { attempt } => format!("reconnecting (attempt {attempt})"),
        SoloistStatus::BinaryNotFound => "soloist binary not found".into(),
        SoloistStatus::BinaryExpired => "soloist build expired — install a newer one".into(),
        SoloistStatus::Failed { reason } => format!("soloist failed: {reason}"),
    }
}

fn draw_now_playing(frame: &mut Frame, area: Rect, state: &AppState, now_ms: u64) {
    let playback = &state.playback;
    let device = match (&state.soloist, &state.device) {
        (SoloistStatus::Connected, Some(device)) if !device.logged_in => {
            format!(
                " {} — not logged in (pair soloist once) ",
                device.device_name
            )
        }
        (SoloistStatus::Connected, Some(device)) if device.is_active => {
            format!(" {} — active ", device.device_name)
        }
        (SoloistStatus::Connected, Some(device)) => {
            format!(
                " {} — not the active device (d to activate) ",
                device.device_name
            )
        }
        (status, _) => format!(" {} ", soloist_label(status)),
    };
    let mut badges = Vec::new();
    if let Some(quality) = &playback.audio_quality {
        badges.push(quality.badge());
    }
    if let Some(volume) = playback.volume {
        badges.push(format!("vol {volume}"));
    }
    if playback.options.shuffle {
        badges.push("shuffle".into());
    }
    if playback.options.repeat != RepeatMode::Off {
        badges.push(format!("repeat {}", playback.options.repeat));
    }
    let mut block = Block::bordered()
        .border_style(Style::new().fg(DIM))
        .title(clean(&device));
    if !badges.is_empty() {
        block = block.title_bottom(Line::from(format!(" {} ", badges.join(" · "))).right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [title_area, gauge_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);

    let glyph = match playback.status {
        PlaybackStatus::Playing => "▶",
        PlaybackStatus::Paused => "⏸",
        PlaybackStatus::Buffering => "…",
        PlaybackStatus::Stopped => "■",
        PlaybackStatus::Unknown => "?",
    };
    let Some(track) = &playback.track else {
        frame.render_widget(
            Paragraph::new(format!("{glyph} nothing playing")).style(Style::new().fg(DIM)),
            title_area,
        );
        return;
    };
    let mut title = vec![
        Span::styled(format!("{glyph} "), Style::new().fg(ACCENT)),
        Span::styled(
            clean(track.display_name()),
            Style::new().add_modifier(Modifier::BOLD),
        ),
    ];
    let artists = track.artist_line();
    if !artists.is_empty() {
        title.push(Span::raw(format!(" — {}", clean(&artists))));
    }
    if let Some(album) = track.album.as_ref().and_then(|a| a.name.as_deref()) {
        title.push(Span::styled(
            format!("  ({})", clean(album)),
            Style::new().fg(DIM),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(title)), title_area);

    let position = state.progress_ms(now_ms);
    let (ratio, label) = match track.duration_ms {
        Some(duration) if duration > 0 => (
            (position as f64 / duration as f64).clamp(0.0, 1.0),
            format!("{} / {}", clock(position), clock(duration)),
        ),
        _ => (0.0, clock(position)),
    };
    frame.render_widget(
        LineGauge::default()
            .ratio(ratio)
            .label(label)
            .filled_symbol("━")
            .unfilled_symbol("─")
            .filled_style(Style::new().fg(ACCENT))
            .unfilled_style(Style::new().fg(DIM)),
        gauge_area,
    );
}

/// The one-line footer: the search prompt, else the most pressing message.
fn draw_footer(frame: &mut Frame, area: Rect, ui: &Ui, state: &AppState, now_ms: u64) {
    if ui.mode == Mode::SearchInput {
        let prompt = format!("/{}", ui.input);
        let width = u16::try_from(Line::from(prompt.as_str()).width()).unwrap_or(u16::MAX);
        frame.render_widget(Paragraph::new(prompt), area);
        frame.set_cursor_position(Position::new(
            area.x
                .saturating_add(width)
                .min(area.right().saturating_sub(1)),
            area.y,
        ));
        return;
    }
    let warn = Style::new().fg(Color::Yellow);
    let (text, style) = if let Some(error) = &state.last_error {
        (
            format!("{error}  (Esc to dismiss)"),
            Style::new().fg(Color::Red),
        )
    } else if let Some(notice) = &ui.notice {
        (notice.clone(), warn)
    } else if let Some(until) = state.library.quota_until_ms.filter(|until| *until > now_ms) {
        (
            format!(
                "Spotify API quota exceeded; search and lists are paused for {}s. Playback is unaffected.",
                (until - now_ms).div_ceil(1000)
            ),
            warn,
        )
    } else if state.auth == AuthState::LoggedOut {
        (
            "Not logged in to the Web API — run sp-cli login for search and playlists.".into(),
            warn,
        )
    } else if state.auth == AuthState::NeedsReauth {
        (
            "The Spotify session expired — run sp-cli login again.".into(),
            warn,
        )
    } else if let Some(days) = state
        .soloist_expires_in_days(now_ms)
        .filter(|days| *days <= EXPIRY_WARNING_DAYS)
    {
        (
            format!("The soloist build expires in {days} day(s) — download a new one."),
            warn,
        )
    } else if let AuthState::LoggedIn {
        refresh_expires_in_days: Some(days),
    } = state.auth
    {
        (
            format!("The Web API login expires in {days} day(s) — run sp-cli login to renew."),
            warn,
        )
    } else {
        (
            "? help   / search   Space play/pause   n next   b previous   q quit".into(),
            Style::new().fg(DIM),
        )
    };
    frame.render_widget(Paragraph::new(text).style(style), area);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let height = u16::try_from(HELP.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let popup = area.centered(Constraint::Length(74), Constraint::Length(height));
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(keys, what)| {
            Line::from(vec![
                Span::styled(format!(" {keys:<15}"), Style::new().fg(ACCENT)),
                Span::raw(*what),
            ])
        })
        .collect();
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" Keys (any key closes) ")),
        popup,
    );
}

/// Draws one frame. `now_ms` is the wall clock used for the progress bar.
pub fn draw(frame: &mut Frame, ui: &mut Ui, state: &AppState, now_ms: u64) {
    ui.clamp(state);
    let [top, now_playing, footer] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(4),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    // Narrow terminals drop the side panes unless one of them has the focus.
    let show_playlists = top.width >= 70 || ui.focus == Pane::Playlists;
    let show_queue = top.width >= 110 || ui.focus == Pane::Queue;
    let show_main = top.width >= 70 || ui.focus == Pane::Main;
    let [playlists, main, queue] = Layout::horizontal([
        Constraint::Length(if show_playlists { 30 } else { 0 }),
        if show_main {
            Constraint::Min(0)
        } else {
            Constraint::Length(0)
        },
        if !show_queue {
            Constraint::Length(0)
        } else if show_main {
            Constraint::Length(36)
        } else {
            Constraint::Min(0)
        },
    ])
    .areas(top);

    if show_playlists && playlists.width > 2 {
        draw_playlists(frame, playlists, ui, state);
    }
    if show_main && main.width > 2 {
        let focused = ui.focus == Pane::Main;
        match ui.main {
            MainView::Search => draw_search(frame, main, ui, state, focused),
            MainView::Collection => draw_collection(frame, main, ui, state, focused),
        }
    }
    if show_queue && queue.width > 2 {
        draw_queue(frame, queue, ui, state);
    }
    draw_now_playing(frame, now_playing, state, now_ms);
    draw_footer(frame, footer, ui, state, now_ms);
    if ui.help {
        draw_help(frame, frame.area());
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use sp_core::{DeviceInfo, Playback, PositionAnchor, Track};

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

    #[test]
    fn a_wide_screen_shows_all_three_panes_and_the_player() {
        let state = playing(sample_state());
        let mut ui = Ui {
            focus: Pane::Main,
            main: MainView::Collection,
            ..Ui::default()
        };
        let text = screen(&mut ui, &state, 140, 20);
        for expected in [
            "Playlists",
            "playlist p1",
            "Open playlist",
            "8 of 30 tracks",
            "track c0",
            "Queue (2)",
            "queued 1",
            "spotify-rust — active",
            "▶ Now Song",
            // 60 s at the anchor plus 3 s of wall clock.
            "1:03 / 2:00",
            "vol 40",
            "? help",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
        // The playing track is marked in the list.
        let marked = text.lines().find(|l| l.contains("track c1")).unwrap();
        assert!(marked.contains('▶'), "{marked}");
    }

    #[test]
    fn emoji_sequences_are_reduced_to_their_base_characters() {
        assert_eq!(clean("a⚡️ b"), "a⚡ b");
        assert_eq!(
            clean(
                "x👨‍👩y	z
"
            ),
            "x👨👩yz"
        );
    }

    #[test]
    fn search_results_are_grouped_and_messages_replace_missing_lists() {
        let mut state = sample_state();
        let mut ui = Ui {
            focus: Pane::Main,
            ..Ui::default()
        };
        let text = screen(&mut ui, &state, 120, 24);
        for expected in ["Search: q", "Tracks", "Albums", "Artists", "album al"] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }

        state.library.search = Load::Failed("boom happened".into());
        state.library.playlists = Load::Loading;
        state.last_error = Some("engine said no".into());
        let text = screen(&mut ui, &state, 120, 24);
        for expected in [
            "boom happened",
            "Loading…",
            "engine said no",
            "nothing playing",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn the_prompt_help_and_tiny_screens_render() {
        let state = sample_state();
        let mut ui = Ui {
            mode: Mode::SearchInput,
            input: "daft".into(),
            ..Ui::default()
        };
        assert!(screen(&mut ui, &state, 100, 20).contains("/daft"));
        ui.mode = Mode::Normal;
        ui.help = true;
        assert!(screen(&mut ui, &state, 100, 30).contains("add the selected track"));
        ui.help = false;
        // Narrow: only the focused pane is shown; nothing panics when tiny.
        let text = screen(&mut ui, &state, 50, 12);
        assert!(text.contains("Playlists") && !text.contains("Queue"));
        for (width, height) in [(1, 1), (3, 2), (10, 4), (20, 6)] {
            screen(&mut ui, &state, width, height);
        }
        // A selection past the end of every list is pulled back in.
        ui.playlists_sel = 500;
        screen(&mut ui, &AppState::default(), 100, 20);
        assert_eq!(ui.playlists_sel, 0);
    }
}
