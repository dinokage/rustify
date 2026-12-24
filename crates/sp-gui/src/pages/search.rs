//! Search: the box in the top bar, which searches as you type, and the
//! results page.

use std::time::Duration;

use eframe::egui::{
    self, Align2, CornerRadius, Key, Margin, Rect, RichText, ScrollArea, Sense, Ui, Vec2, pos2,
    vec2,
};
use sp_core::{AppCommand, EntityKind, Load, MediaItem, SearchResults};

use crate::nav::{Cx, Route, View};
use crate::pages::home::{activate, card_grid, card_row, item_menu};
use crate::theme::*;

/// How long the text must rest before it is searched for.
const PAUSE: f64 = 0.35;
/// Shorter queries are not sent while typing.
const MIN_LENGTH: usize = 2;

/// Which results the page shows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Songs,
    Artists,
    Albums,
    Playlists,
    Podcasts,
}

/// What the search remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// The text in the box.
    pub text: String,
    /// Put the keyboard focus in the box on the next frame.
    pub focus: bool,
    pub selected: Option<usize>,
    pub filter: Filter,
    /// When the text last changed, in the UI's clock.
    edited_at: Option<f64>,
    /// The query last sent, so that it is not sent twice.
    sent: String,
    /// The query whose hearts were asked about.
    checked: String,
}

fn send(view: &mut View, cx: &mut Cx<'_>) {
    let query = view.search.text.trim().to_string();
    view.search.edited_at = None;
    if query == view.search.sent {
        return;
    }
    view.search.sent = query.clone();
    view.search.selected = None;
    cx.out.push(AppCommand::Search { query });
    if !view.search.sent.is_empty() {
        view.go(Route::Search, cx.out);
    }
}

/// The search box of the top bar.
pub fn search_box(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let field = egui::TextEdit::singleline(&mut view.search.text)
        .hint_text("Search tracks, albums, artists, playlists, podcasts")
        .desired_width(360.0)
        .margin(Margin::symmetric(10, 5));
    let response = ui.add(field);
    if std::mem::take(&mut view.search.focus) {
        response.request_focus();
    }
    let now = ui.input(|i| i.time);
    if response.changed() {
        view.search.edited_at = Some(now);
    }
    if response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
        view.search.text.clear();
        response.surrender_focus();
        send(view, cx);
        return;
    }
    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        return send(view, cx);
    }
    // Typing: search once the text has rested, and clear at once.
    let Some(edited_at) = view.search.edited_at else {
        return;
    };
    let length = view.search.text.trim().chars().count();
    if length == 0 {
        send(view, cx);
    } else if length < MIN_LENGTH {
        view.search.edited_at = None;
    } else if now - edited_at >= PAUSE {
        send(view, cx);
    } else {
        let wait = (PAUSE - (now - edited_at)).max(0.0);
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(wait));
    }
}

fn chip(ui: &mut Ui, text: &str, on: bool) -> bool {
    let (fill, color) = if on { (FG, BG) } else { (RAISED, FG) };
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).color(color))
            .fill(fill)
            .corner_radius(CornerRadius::same(12)),
    )
    .clicked()
}

/// Rows of tracks or episodes, with hearts on the tracks.
fn rows(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, items: &[MediaItem], first: usize) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for (offset, item) in items.iter().enumerate() {
        let index = first + offset;
        let selected = view.search.selected == Some(index);
        let response = row(ui, &media_row(index, item, false, cx.state), selected);
        let mut liked = false;
        if item.kind == EntityKind::Track {
            // The heart sits just left of the duration.
            let place = Rect::from_center_size(
                pos2(response.rect.right() - 92.0, response.rect.center().y),
                Vec2::splat(26.0),
            );
            let saved = cx.state.library.saved.get(&item.uri).copied();
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(place));
            if heart_button(&mut child, saved, 26.0, &item.name) {
                liked = true;
                cx.out.push(AppCommand::SetSaved {
                    uri: item.uri.clone(),
                    saved: saved != Some(true),
                });
            }
        }
        if liked {
            continue;
        }
        if response.double_clicked() {
            activate(view, cx, item);
        } else if response.clicked() {
            view.search.selected = Some(index);
        }
        response.context_menu(|ui| {
            item_menu(ui, view, cx, item);
            if item.kind != EntityKind::Track {
                return;
            }
            ui.menu_button("Add to playlist", |ui| {
                for target in cx.state.library.playlists.ready().into_iter().flatten() {
                    if ui.button(&target.name).clicked() {
                        cx.out.push(AppCommand::AddToPlaylist {
                            playlist_uri: target.uri.clone(),
                            uris: vec![item.uri.clone()],
                        });
                        ui.close();
                    }
                }
            });
        });
    }
}

/// The best match, drawn large.
fn top_result(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, item: &MediaItem, width: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 196.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("Top result: {}", item.name),
        )
    });
    let fill = if response.hovered() { RULE } else { RAISED };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    let art = Rect::from_min_size(rect.min + vec2(18.0, 18.0), Vec2::splat(92.0));
    let texture = item
        .image
        .as_deref()
        .and_then(|url| cx.images.get(ui.ctx(), url));
    let radius = if item.kind == EntityKind::Artist {
        46
    } else {
        6
    };
    picture(ui, art, texture.as_ref(), radius);
    let text = Rect::from_min_max(
        pos2(rect.left() + 18.0, art.bottom() + 12.0),
        pos2(rect.right() - 18.0, rect.bottom() - 14.0),
    );
    text_in(ui, text, Align2::LEFT_TOP, &item.name, 24.0, FG);
    let kind = match item.kind {
        EntityKind::Artist => "Artist".to_string(),
        EntityKind::Album => format!("Album · {}", item.detail),
        EntityKind::Playlist => format!("Playlist · {}", item.detail),
        _ => format!("Song · {}", item.detail),
    };
    text_in(ui, text, Align2::LEFT_BOTTOM, &kind, 12.5, SOFT);
    if response.clicked() {
        activate(view, cx, item);
    }
    response.context_menu(|ui| item_menu(ui, view, cx, item));
}

fn everything(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, results: &SearchResults) {
    let best = results.artists.first().or(results.tracks.first());
    let songs = &results.tracks[..results.tracks.len().min(4)];
    if let Some(best) = best {
        let wide = ui.available_width() >= 640.0;
        let left = if wide { 320.0 } else { ui.available_width() };
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Top result").size(18.0).strong());
                ui.add_space(4.0);
                top_result(ui, view, cx, best, left);
            });
            if wide && !songs.is_empty() {
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new("Songs").size(18.0).strong());
                    ui.add_space(4.0);
                    rows(ui, view, cx, songs, 0);
                });
            }
        });
    }
    card_row(ui, view, cx, "Artists", &results.artists);
    card_row(ui, view, cx, "Albums", &results.albums);
    card_row(ui, view, cx, "Playlists", &results.playlists);
    card_row(ui, view, cx, "Podcasts", &results.shows);
    card_row(ui, view, cx, "Audiobooks", &results.audiobooks);
    if !results.episodes.is_empty() {
        ui.add_space(18.0);
        ui.label(RichText::new("Episodes").size(18.0).strong());
        rows(ui, view, cx, &results.episodes, results.tracks.len());
    }
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let library = &cx.state.library;
    let results = match &library.search {
        Load::Ready(results) => results,
        Load::Idle => {
            header(ui, "Search", "");
            return note(
                ui,
                "Type in the box above: results appear as you type.",
                DIM,
            );
        }
        Load::Loading => {
            header(ui, "Search", &library.search_query);
            return note(ui, "Searching…", DIM);
        }
        Load::Failed(reason) => {
            header(ui, "Search", &library.search_query);
            return note(ui, reason, ERROR);
        }
    };
    if results.is_empty() {
        header(ui, "Search", "");
        return note(
            ui,
            &format!("Nothing found for \"{}\".", library.search_query),
            DIM,
        );
    }
    // Ask once per query which of the songs are liked.
    if view.search.checked != library.search_query {
        view.search.checked = library.search_query.clone();
        let uris: Vec<String> = results.tracks.iter().map(|t| t.uri.clone()).collect();
        if !uris.is_empty() {
            cx.out.push(AppCommand::CheckSaved { uris });
        }
    }
    let podcasts =
        !(results.shows.is_empty() && results.episodes.is_empty() && results.audiobooks.is_empty());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (label, filter, any) in [
            ("All", Filter::All, true),
            ("Songs", Filter::Songs, !results.tracks.is_empty()),
            ("Artists", Filter::Artists, !results.artists.is_empty()),
            ("Albums", Filter::Albums, !results.albums.is_empty()),
            (
                "Playlists",
                Filter::Playlists,
                !results.playlists.is_empty(),
            ),
            ("Podcasts", Filter::Podcasts, podcasts),
        ] {
            if any && chip(ui, label, view.search.filter == filter) {
                view.search.filter = filter;
            }
        }
    });
    ui.add_space(10.0);
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match view.search.filter {
            Filter::All => everything(ui, view, cx, results),
            Filter::Songs => rows(ui, view, cx, &results.tracks, 0),
            Filter::Artists => card_grid(ui, view, cx, &results.artists),
            Filter::Albums => card_grid(ui, view, cx, &results.albums),
            Filter::Playlists => card_grid(ui, view, cx, &results.playlists),
            Filter::Podcasts => {
                card_grid(ui, view, cx, &results.shows);
                card_grid(ui, view, cx, &results.audiobooks);
                rows(ui, view, cx, &results.episodes, results.tracks.len());
            }
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::testing::{item, sample, sent, shot, shots_wanted, window};

    fn with_podcasts() -> sp_core::AppState {
        let mut state = sample();
        if let Load::Ready(results) = &mut state.library.search {
            results.shows = vec![item(EntityKind::Show, 0, "Signal Path", "Studio Notes")];
            results.episodes = vec![item(EntityKind::Episode, 0, "On tape loops", "Signal Path")];
        }
        state
    }

    #[test]
    fn results_ask_about_hearts_once_and_clicks_open_play_and_like() {
        let mut window = window(Route::Search, with_podcasts(), false);
        let first = sent(&mut window);
        assert!(
            matches!(&first[..], [AppCommand::CheckSaved { uris }] if uris.len() == 3),
            "{first:?}"
        );
        assert!(sent(&mut window).is_empty());
        window
            .get_by_label("Save Glass Harbor to your library")
            .click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::SetSaved {
                uri: "spotify:track:0".into(),
                saved: true
            }]
        );
        // The Songs chip leaves only the rows.
        // The chip comes before the heading of the same name.
        window.get_all_by_label("Songs").next().unwrap().click();
        sent(&mut window);
        assert_eq!(window.state().view.search.filter, Filter::Songs);
        assert!(
            window
                .query_by_label("Top result: Kessler & Vane")
                .is_none()
        );
        assert!(
            window
                .query_by_label("Paper Lanterns, Kessler & Vane")
                .is_some()
        );
    }

    #[test]
    fn the_top_result_opens_what_it_is() {
        let mut window = window(Route::Search, with_podcasts(), false);
        sent(&mut window);
        window.get_by_label("Top result: Kessler & Vane").click();
        // The page it opens then asks for its own things; the first intent
        // is the opening.
        assert_eq!(
            sent(&mut window).first(),
            Some(&AppCommand::OpenCollection {
                uri: "spotify:artist:1".into()
            })
        );
        assert_eq!(
            window.state().view.route,
            Route::Collection("spotify:artist:1".into())
        );
    }

    #[test]
    fn the_states_without_results_each_say_so() {
        for (load, expected) in [
            (
                Load::Idle,
                "Type in the box above: results appear as you type.",
            ),
            (Load::Loading, "Searching…"),
            (Load::Failed("offline".into()), "offline"),
            (
                Load::Ready(SearchResults::default()),
                "Nothing found for \"night\".",
            ),
        ] {
            let mut state = sample();
            state.library.search = load;
            let window = window(Route::Search, state, false);
            assert!(window.query_by_label(expected).is_some(), "{expected}");
        }
    }

    #[test]
    fn typing_searches_after_a_pause_and_not_twice() {
        let mut view = View::default();
        let (mut out, mut config, mut save) = (Vec::new(), sp_core::Config::default(), false);
        let state = sample();
        let mut images = crate::images::Images::disabled();
        let mut cx = Cx {
            state: &state,
            images: &mut images,
            out: &mut out,
            now_ms: 0,
            config: &mut config,
            save_config: &mut save,
        };
        view.search.text = "  glass ".into();
        send(&mut view, &mut cx);
        send(&mut view, &mut cx);
        assert_eq!(
            out,
            vec![AppCommand::Search {
                query: "glass".into()
            }]
        );
        assert_eq!(view.route, Route::Search);
    }

    #[test]
    fn search_shot() {
        if !shots_wanted() {
            return;
        }
        shot(&mut window(Route::Search, with_podcasts(), true), "search");
        let mut songs = window(Route::Search, with_podcasts(), true);
        songs.state_mut().view.search.filter = Filter::Songs;
        songs.run_steps(3);
        shot(&mut songs, "search_songs");
    }
}
