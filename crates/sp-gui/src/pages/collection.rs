//! The open playlist, album, show or liked songs: a header with the cover,
//! then the tracks as a table.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, Rect, ScrollArea, Sense, Stroke, Ui, Vec2,
    pos2, vec2,
};
use sp_core::{AppCommand, AppState, Collection, EntityKind, LIKED_SONGS_URI, MediaItem};

use crate::nav::{Cx, View};
use crate::theme::*;

/// Ask for the next page when this many rows from the end are on screen.
const LOAD_MORE_MARGIN: usize = 8;
const COVER: f32 = 168.0;
/// Narrower than this, the album and date columns are left out.
const WIDE: f32 = 760.0;

/// What the page remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    pub selected: Option<usize>,
    /// Text the list is narrowed to.
    pub filter: String,
    /// Row being dragged to a new place, and the row it is over.
    dragging: Option<(usize, usize)>,
    /// The rows whose hearts were last asked about, to ask once per screenful.
    checked: Option<(String, usize, usize)>,
}

/// A short date from an RFC 3339 timestamp: `2026-03-09T…` becomes `9 Mar 2026`.
fn short_date(stamp: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = stamp.get(..10).unwrap_or_default().split('-');
    let (year, month, day) = (parts.next(), parts.next(), parts.next());
    match (
        year,
        month.and_then(|m| m.parse::<usize>().ok()),
        day.and_then(|d| d.parse::<u32>().ok()),
    ) {
        (Some(year), Some(month @ 1..=12), Some(day)) => {
            format!("{day} {} {year}", MONTHS[month - 1])
        }
        _ => String::new(),
    }
}

fn kind_label(collection: &Collection) -> &'static str {
    if collection.uri == LIKED_SONGS_URI {
        return "PLAYLIST";
    }
    match collection.kind {
        EntityKind::Album => "ALBUM",
        EntityKind::Show => "PODCAST",
        EntityKind::Audiobook => "AUDIOBOOK",
        _ => "PLAYLIST",
    }
}

/// Mixes `amount` of `tint` into the background colour.
fn wash(tint: Color32, amount: f32) -> Color32 {
    let mix = |a: u8, b: u8| (f32::from(a) * amount + f32::from(b) * (1.0 - amount)) as u8;
    Color32::from_rgb(
        mix(tint.r(), BG.r()),
        mix(tint.g(), BG.g()),
        mix(tint.b(), BG.b()),
    )
}

/// The band at the top: a wash of the cover's colour, the cover, and what
/// this is.
fn banner(ui: &mut Ui, collection: &Collection, cx: &mut Cx<'_>) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, COVER + 32.0), Sense::hover());
    let tint = collection
        .image
        .as_deref()
        .and_then(|url| cx.images.tint(url))
        .unwrap_or(RAISED);
    // A vertical fade, as thin bands: lighter at the top.
    let bands = 24;
    for band in 0..bands {
        let t = band as f32 / bands as f32;
        let y = rect.top() + rect.height() * t;
        let strip = Rect::from_min_max(
            pos2(rect.left(), y),
            pos2(rect.right(), y + rect.height() / bands as f32 + 0.5),
        );
        let radius = if band == 0 {
            CornerRadius {
                nw: 10,
                ne: 10,
                sw: 0,
                se: 0,
            }
        } else {
            CornerRadius::ZERO
        };
        ui.painter()
            .rect_filled(strip, radius, wash(tint, 0.55 * (1.0 - t)));
    }
    let art = Rect::from_min_size(rect.min + vec2(16.0, 16.0), Vec2::splat(COVER));
    let texture = collection
        .image
        .as_deref()
        .and_then(|url| cx.images.get(ui.ctx(), url));
    picture(ui, art, texture.as_ref(), 8);
    let text = Rect::from_min_max(
        pos2(art.right() + 20.0, art.top()),
        pos2(rect.right() - 16.0, art.bottom()),
    );
    let line = |from_bottom: f32, height: f32| {
        Rect::from_min_max(
            pos2(text.left(), text.bottom() - from_bottom - height),
            pos2(text.right(), text.bottom() - from_bottom),
        )
    };
    text_in(
        ui,
        line(0.0, 20.0),
        Align2::LEFT_CENTER,
        &collection_meta(collection),
        13.5,
        SOFT,
    );
    text_in(
        ui,
        line(26.0, 46.0),
        Align2::LEFT_CENTER,
        &collection.name,
        34.0,
        FG,
    );
    text_in(
        ui,
        line(78.0, 16.0),
        Align2::LEFT_CENTER,
        kind_label(collection),
        11.0,
        SOFT,
    );
}

fn play_from(collection: &Collection, index: usize, out: &mut Vec<AppCommand>) {
    let mut rest = collection.items.iter().skip(index).map(|i| i.uri.clone());
    if let Some(uri) = rest.next() {
        out.push(AppCommand::PlayThenQueue {
            uri,
            then: rest.collect(),
        });
    }
}

/// The buttons under the banner, and the filter field at the right.
fn actions(ui: &mut Ui, view: &mut View, collection: &Collection, cx: &mut Cx<'_>) {
    let liked = collection.uri == LIKED_SONGS_URI;
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        if icon_button(ui, Icon::Play, 46.0, Some(ACCENT), "Play") {
            if liked {
                // The liked songs are not a playable context: start at the top.
                play_from(collection, 0, cx.out);
            } else {
                cx.out.push(AppCommand::Play {
                    uri: collection.uri.clone(),
                });
            }
        }
        ui.add_space(6.0);
        let shuffle = cx.state.playback.options.shuffle;
        let hint = if shuffle {
            "Shuffle: on"
        } else {
            "Shuffle: off"
        };
        if mode_button(ui, "Shuffle", hint, shuffle, paint_shuffle).clicked() {
            cx.out.push(AppCommand::ToggleShuffle);
        }
        if !liked {
            // Saving an album, or following a playlist or show.
            let saved = cx.state.library.saved.get(&collection.uri).copied();
            if heart_button(ui, saved, 30.0, &collection.name) {
                cx.out.push(AppCommand::SetSaved {
                    uri: collection.uri.clone(),
                    saved: saved != Some(true),
                });
            }
        }
        if ui.button("+ Queue all").clicked() {
            cx.out.push(AppCommand::QueueAll {
                uris: collection.items.iter().map(|i| i.uri.clone()).collect(),
            });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            ui.add(
                egui::TextEdit::singleline(&mut view.collection.filter)
                    .hint_text("Filter this list")
                    .desired_width(180.0),
            );
        });
    });
}

/// Where each column of the table sits within a row of the given width.
struct Columns {
    number: Rect,
    art: Option<Rect>,
    title: Rect,
    album: Option<Rect>,
    added: Option<Rect>,
    heart: Rect,
    time: Rect,
}

fn columns(row: Rect, with_art: bool, with_dates: bool) -> Columns {
    let inner = row.shrink2(vec2(12.0, 5.0));
    let span = |left: f32, right: f32| {
        Rect::from_min_max(pos2(left, inner.top()), pos2(right, inner.bottom()))
    };
    let number = span(inner.left(), inner.left() + 28.0);
    let mut left = number.right() + 14.0;
    let art = with_art.then(|| {
        let rect = Rect::from_min_size(pos2(left, inner.top()), Vec2::splat(inner.height()));
        left = rect.right() + 12.0;
        rect
    });
    let time = span(inner.right() - 52.0, inner.right());
    let heart = span(time.left() - 34.0, time.left() - 6.0);
    let mut right = heart.left() - 10.0;
    let wide = row.width() >= WIDE;
    let added = (wide && with_dates).then(|| {
        let rect = span(right - 104.0, right);
        right = rect.left() - 10.0;
        rect
    });
    let album = wide.then(|| {
        let rect = span(right - (right - left) * 0.36, right);
        right = rect.left() - 12.0;
        rect
    });
    Columns {
        number,
        art,
        title: span(left, right),
        album,
        added,
        heart,
        time,
    }
}

fn column_titles(ui: &mut Ui, with_art: bool, with_dates: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let at = columns(rect, with_art, with_dates);
    text_in(ui, at.number, Align2::RIGHT_CENTER, "#", 11.5, DIM);
    let title = Rect::from_min_max(
        pos2(at.art.map_or(at.title.left(), |a| a.left()), at.title.top()),
        at.title.max,
    );
    text_in(ui, title, Align2::LEFT_CENTER, "TITLE", 11.0, DIM);
    if let Some(album) = at.album {
        text_in(ui, album, Align2::LEFT_CENTER, "ALBUM", 11.0, DIM);
    }
    if let Some(added) = at.added {
        text_in(ui, added, Align2::LEFT_CENTER, "DATE ADDED", 11.0, DIM);
    }
    text_in(ui, at.time, Align2::RIGHT_CENTER, "TIME", 11.0, DIM);
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, RULE));
}

/// How a row is drawn.
#[derive(Clone, Copy)]
struct Look {
    selected: bool,
    with_art: bool,
    with_dates: bool,
}

/// What happened to a row this frame.
struct RowEvents {
    response: egui::Response,
    heart: bool,
}

fn track_row(
    ui: &mut Ui,
    index: usize,
    item: &MediaItem,
    state: &AppState,
    look: Look,
    cx_images: &mut crate::images::Images,
) -> RowEvents {
    let Look {
        selected,
        with_art,
        with_dates,
    } = look;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW_HEIGHT),
        Sense::click_and_drag(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("{}, {}", item.name, item.detail),
        )
    });
    if selected || response.hovered() {
        let fill = if selected { RAISED } else { HOVER };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    }
    let playing = state
        .playback
        .track
        .as_ref()
        .is_some_and(|t| t.uri == item.uri);
    let at = columns(rect, with_art, with_dates);
    if playing {
        let mark = pos2(at.number.right() - 6.0, at.number.center().y);
        paint_icon(
            ui.painter(),
            Rect::from_center_size(mark, Vec2::splat(11.0)),
            Icon::Play,
            ACCENT,
        );
    } else {
        let number = (index + 1).to_string();
        text_in(ui, at.number, Align2::RIGHT_CENTER, &number, 13.0, DIM);
    }
    if let Some(art) = at.art {
        let texture = item
            .image
            .as_deref()
            .and_then(|url| cx_images.get(ui.ctx(), url));
        picture(ui, art, texture.as_ref(), 4);
    }
    let title_color = if playing { ACCENT } else { FG };
    if item.detail.is_empty() {
        text_in(
            ui,
            at.title,
            Align2::LEFT_CENTER,
            &item.name,
            14.5,
            title_color,
        );
    } else {
        text_in(
            ui,
            at.title,
            Align2::LEFT_TOP,
            &item.name,
            14.5,
            title_color,
        );
        text_in(ui, at.title, Align2::LEFT_BOTTOM, &item.detail, 12.5, DIM);
    }
    if let Some(album) = at.album {
        let name = item.album.as_deref().unwrap_or_default();
        text_in(ui, album, Align2::LEFT_CENTER, name, 13.0, DIM);
    }
    if let Some(added) = at.added {
        let date = item.added_at.as_deref().map(short_date).unwrap_or_default();
        text_in(ui, added, Align2::LEFT_CENTER, &date, 12.5, DIM);
    }
    let time = item.duration_ms.map(clock).unwrap_or_default();
    text_in(ui, at.time, Align2::RIGHT_CENTER, &time, 13.0, DIM);
    // The heart sits on top of the row and takes its own clicks.
    let mut heart = false;
    if item.kind == EntityKind::Track {
        let saved = state.library.saved.get(&item.uri).copied();
        let place = Rect::from_center_size(at.heart.center(), Vec2::splat(26.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(place));
        heart = heart_button(&mut child, saved, 26.0, &item.name);
    }
    RowEvents { response, heart }
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let state = cx.state;
    let Some(collection) = state.library.collection.ready() else {
        header(ui, "Nothing open", "");
        load_note(
            ui,
            &state.library.collection,
            "Open a playlist from the left, or an album or artist from a search.",
        );
        return;
    };
    let liked = collection.uri == LIKED_SONGS_URI;
    let playlist = collection.kind == EntityKind::Playlist && !liked;
    // Albums show one cover for all tracks; playlists show each track's.
    let with_art = !matches!(collection.kind, EntityKind::Album | EntityKind::Audiobook);
    let with_dates = collection.items.iter().any(|i| i.added_at.is_some());

    banner(ui, collection, cx);
    ui.add_space(10.0);
    actions(ui, view, collection, cx);
    ui.add_space(8.0);
    if collection.items.is_empty() {
        note(ui, "Empty.", DIM);
        return;
    }
    let needle = view.collection.filter.trim().to_lowercase();
    let shown: Vec<usize> = collection
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            needle.is_empty()
                || [&item.name, &item.detail]
                    .into_iter()
                    .chain(item.album.as_ref())
                    .any(|text| text.to_lowercase().contains(&needle))
        })
        .map(|(index, _)| index)
        .collect();
    if shown.is_empty() {
        note(ui, "Nothing in this list matches.", DIM);
        return;
    }
    column_titles(ui, with_art, with_dates);
    // Rows can be dragged to a new place in a playlist that is shown whole.
    let can_reorder = playlist && needle.is_empty();
    let total = shown.len();
    let mut drop: Option<(usize, usize)> = None;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, total, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if needle.is_empty()
                && range.end + LOAD_MORE_MARGIN >= total
                && collection.next_offset.is_some()
                && !collection.loading_more
            {
                cx.out.push(AppCommand::LoadMoreCollection);
            }
            // Ask once per screenful which of these tracks are liked.
            let asked = (collection.uri.clone(), range.start, range.end);
            if view.collection.checked.as_ref() != Some(&asked) {
                let uris: Vec<String> = shown[range.clone()]
                    .iter()
                    .map(|&i| &collection.items[i])
                    .filter(|item| item.kind == EntityKind::Track)
                    .map(|item| item.uri.clone())
                    .collect();
                if !uris.is_empty() {
                    cx.out.push(AppCommand::CheckSaved { uris });
                }
                view.collection.checked = Some(asked);
            }
            let top = ui.cursor().top();
            for position in range.clone() {
                let index = shown[position];
                let item = &collection.items[index];
                let selected = view.collection.selected == Some(index);
                let look = Look {
                    selected,
                    with_art,
                    with_dates,
                };
                let events = track_row(ui, index, item, state, look, cx.images);
                let response = events.response;
                if events.heart {
                    let saved = state.library.saved.get(&item.uri).copied();
                    cx.out.push(AppCommand::SetSaved {
                        uri: item.uri.clone(),
                        saved: saved != Some(true),
                    });
                } else if response.double_clicked() {
                    if is_container(item.kind) {
                        view.open(&item.uri, cx.out);
                    } else {
                        cx.out.push(AppCommand::Play {
                            uri: item.uri.clone(),
                        });
                    }
                } else if response.clicked() {
                    view.collection.selected = Some(index);
                }
                if can_reorder {
                    if response.drag_started() {
                        view.collection.dragging = Some((index, index));
                    }
                    if response.drag_stopped() {
                        drop = view.collection.dragging.take();
                    }
                }
                response.context_menu(|ui| {
                    if ui.button("Play").clicked() {
                        cx.out.push(AppCommand::Play {
                            uri: item.uri.clone(),
                        });
                        ui.close();
                    }
                    if item.kind != EntityKind::Track {
                        return;
                    }
                    if ui.button("Play from here").clicked() {
                        play_from(collection, index, cx.out);
                        ui.close();
                    }
                    if ui.button("Add to queue").clicked() {
                        cx.out.push(AppCommand::AddToQueue {
                            uri: item.uri.clone(),
                        });
                        ui.close();
                    }
                    ui.menu_button("Add to playlist", |ui| {
                        let playlists = state.library.playlists.ready();
                        for target in playlists.into_iter().flatten() {
                            if target.uri != collection.uri && ui.button(&target.name).clicked() {
                                cx.out.push(AppCommand::AddToPlaylist {
                                    playlist_uri: target.uri.clone(),
                                    uris: vec![item.uri.clone()],
                                });
                                ui.close();
                            }
                        }
                    });
                    if playlist && ui.button("Remove from this playlist").clicked() {
                        cx.out.push(AppCommand::RemoveFromPlaylist {
                            playlist_uri: collection.uri.clone(),
                            uris: vec![item.uri.clone()],
                        });
                        ui.close();
                    }
                });
            }
            // While a row is dragged, show where it would land.
            if let Some((from, _)) = view.collection.dragging
                && let Some(pointer) = ui.ctx().pointer_interact_pos()
            {
                let offset = ((pointer.y - top) / ROW_HEIGHT).floor().max(0.0) as usize;
                let over = (range.start + offset).min(total - 1);
                view.collection.dragging = Some((from, over));
                let y = top
                    + (over - range.start) as f32 * ROW_HEIGHT
                    + if over > from { ROW_HEIGHT } else { 0.0 };
                ui.painter()
                    .hline(ui.max_rect().x_range(), y, Stroke::new(2.0, ACCENT));
            }
        });
    if let Some((from, to)) = drop
        && let (Ok(from), Ok(to)) = (u32::try_from(from), u32::try_from(to))
    {
        cx.out.push(AppCommand::MovePlaylistItem {
            playlist_uri: collection.uri.clone(),
            from,
            to,
        });
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::nav::Route;
    use crate::testing::{sample, sent, shot, shots_wanted, window};

    fn open() -> Route {
        Route::Collection("spotify:playlist:0".into())
    }

    #[test]
    fn dates_are_shortened_and_odd_ones_left_out() {
        assert_eq!(short_date("2026-03-09T10:00:00Z"), "9 Mar 2026");
        assert_eq!(short_date("2026-12-31"), "31 Dec 2026");
        assert_eq!(short_date("2026-13-01T00:00:00Z"), "");
        assert_eq!(short_date("soon"), "");
    }

    #[test]
    fn opening_asks_once_about_the_hearts_on_screen() {
        let mut window = window(open(), sample(), false);
        let first = sent(&mut window);
        // Only about the rows on screen, and only while the layout settles
        // (the core leaves out what it already knows or has asked).
        assert!(!first.is_empty());
        assert!(
            first.iter().all(
                |c| matches!(c, AppCommand::CheckSaved { uris } if !uris.is_empty() && uris.len() <= 10)
            ),
            "{first:?}"
        );
        // Later frames do not ask again.
        assert!(sent(&mut window).is_empty());
    }

    #[test]
    fn the_header_buttons_and_a_double_click_send_intents() {
        let mut window = window(open(), sample(), false);
        sent(&mut window);
        window.get_by_label("Play").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::Play {
                uri: "spotify:playlist:0".into()
            }]
        );
        window.get_by_label("+ Queue all").click();
        let queued = sent(&mut window);
        assert!(matches!(&queued[..], [AppCommand::QueueAll { uris }] if uris.len() == 10));
        // The playlist's own heart follows or unfollows it.
        window
            .get_by_label("Save Night Drive to your library")
            .click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::SetSaved {
                uri: "spotify:playlist:0".into(),
                saved: true
            }]
        );
        window.get_by_label("Slow Orbit, Kessler & Vane").click();
        assert!(sent(&mut window).is_empty());
        assert_eq!(window.state().view.collection.selected, Some(3));
    }

    #[test]
    fn the_filter_narrows_the_list_and_says_when_nothing_is_left() {
        let mut window = window(open(), sample(), false);
        window.state_mut().view.collection.filter = "orbit".into();
        window.run_steps(3);
        assert!(
            window
                .query_by_label("Slow Orbit, Kessler & Vane")
                .is_some()
        );
        assert!(window.query_by_label_contains("Glass Harbor").is_none());
        window.state_mut().view.collection.filter = "zzz".into();
        window.run_steps(3);
        assert!(
            window
                .query_by_label("Nothing in this list matches.")
                .is_some()
        );
    }

    #[test]
    fn collection_shot() {
        if shots_wanted() {
            shot(&mut window(open(), sample(), true), "collection");
        }
    }
}
