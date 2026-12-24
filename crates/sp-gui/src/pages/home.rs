//! The first screen: the user's recent and most-played music, and their
//! library as cards. (There are no recommendations to show: Spotify gives a
//! personal app none.)

use eframe::egui::{self, Align2, CornerRadius, Rect, ScrollArea, Sense, Ui, Vec2, pos2, vec2};
use sp_core::{AppCommand, EntityKind, Load, MediaItem};

use crate::nav::{Cx, View};
use crate::theme::*;

pub const CARD: f32 = 158.0;
const TILE_HEIGHT: f32 = 56.0;

/// What the page remembers between frames. Also holds what the artist page
/// remembers.
#[derive(Debug, Default)]
pub struct State {
    /// The artist whose follow state was last asked about.
    pub asked_artist: Option<String>,
}

/// What a click on a card or tile does: containers open, the rest plays.
pub fn activate(view: &mut View, cx: &mut Cx<'_>, item: &MediaItem) {
    if is_container(item.kind) || item.kind == EntityKind::Show {
        view.open(&item.uri, cx.out);
    } else {
        cx.out.push(AppCommand::Play {
            uri: item.uri.clone(),
        });
    }
}

/// The right-click menu shared by cards and tiles.
pub fn item_menu(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, item: &MediaItem) {
    if ui.button("Play").clicked() {
        cx.out.push(AppCommand::Play {
            uri: item.uri.clone(),
        });
        ui.close();
    }
    if item.kind == EntityKind::Track {
        if ui.button("Add to queue").clicked() {
            cx.out.push(AppCommand::AddToQueue {
                uri: item.uri.clone(),
            });
            ui.close();
        }
    } else if ui.button("Open").clicked() {
        view.open(&item.uri, cx.out);
        ui.close();
    }
}

/// One card with its picture, click and menu.
pub fn media_card(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, item: &MediaItem) {
    let texture = item
        .image
        .as_deref()
        .and_then(|url| cx.images.get(ui.ctx(), url));
    let round = item.kind == EntityKind::Artist;
    let response = card(ui, item, texture.as_ref(), CARD, round);
    if response.clicked() {
        activate(view, cx, item);
    }
    response.context_menu(|ui| item_menu(ui, view, cx, item));
}

/// A titled row of cards that scrolls sideways.
pub fn card_row(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, title: &str, items: &[MediaItem]) {
    if items.is_empty() {
        return;
    }
    ui.add_space(18.0);
    ui.label(egui::RichText::new(title).size(18.0).strong());
    ui.add_space(4.0);
    ScrollArea::horizontal()
        .id_salt(title)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for item in items {
                    media_card(ui, view, cx, item);
                }
            });
        });
}

/// Cards in rows that wrap to the width available.
pub fn card_grid(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, items: &[MediaItem]) {
    let per_row = ((ui.available_width() / (CARD + 4.0)).floor() as usize).max(1);
    for row in items.chunks(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for item in row {
                media_card(ui, view, cx, item);
            }
        });
    }
}

/// Recently played tracks as compact tiles, three to a row.
fn tiles(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, items: &[MediaItem]) {
    let columns = if ui.available_width() < 620.0 { 2 } else { 3 };
    let gap = 10.0;
    let width = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
    for row in items.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for item in row {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(width, TILE_HEIGHT), Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        format!("{}, {}", item.name, item.detail),
                    )
                });
                let fill = if response.hovered() { RULE } else { RAISED };
                ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                let art = Rect::from_min_size(rect.min, Vec2::splat(TILE_HEIGHT));
                let texture = item
                    .image
                    .as_deref()
                    .and_then(|url| cx.images.get(ui.ctx(), url));
                picture(ui, art, texture.as_ref(), 6);
                let text = Rect::from_min_max(
                    pos2(art.right() + 12.0, rect.top() + 10.0),
                    pos2(rect.right() - 10.0, rect.bottom() - 10.0),
                );
                text_in(ui, text, Align2::LEFT_TOP, &item.name, 13.5, FG);
                text_in(ui, text, Align2::LEFT_BOTTOM, &item.detail, 12.0, DIM);
                if response.clicked() {
                    activate(view, cx, item);
                }
                response.context_menu(|ui| item_menu(ui, view, cx, item));
            }
        });
        ui.add_space(gap - 6.0);
    }
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let library = &cx.state.library;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.label(egui::RichText::new("Home").size(28.0).strong());
            ui.add_space(8.0);
            match &library.home {
                Load::Ready(home) => {
                    let recent = &home.recent[..home.recent.len().min(6)];
                    if !recent.is_empty() {
                        section_heading(ui, "JUMP BACK IN");
                        ui.add_space(4.0);
                        tiles(ui, view, cx, recent);
                    }
                    card_row(ui, view, cx, "Your top tracks", &home.top_tracks);
                    card_row(ui, view, cx, "Your top artists", &home.top_artists);
                }
                Load::Failed(reason) => note(ui, reason, ERROR),
                Load::Loading | Load::Idle => note(ui, "Loading…", DIM),
            }
            // The library loads on its own, so it shows whatever home does.
            if let Some(playlists) = library.playlists.ready() {
                card_row(ui, view, cx, "Your playlists", playlists);
            }
            if let Some(albums) = library.albums.ready() {
                card_row(ui, view, cx, "Saved albums", albums);
            }
            ui.add_space(12.0);
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::nav::Route;
    use crate::testing::{sample, sent, shot, shots_wanted, window};

    #[test]
    fn tiles_play_cards_open_and_the_library_shows_while_home_loads() {
        // Tall enough that every row is on screen and can be clicked.
        let mut window =
            crate::testing::part(View::default(), sample(), false, (1000.0, 1500.0), show);
        sent(&mut window);
        // A recently played track is a tile; a top artist is a card.
        window.get_by_label("Glass Harbor, Kessler & Vane").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::Play {
                uri: "spotify:track:0".into()
            }]
        );
        window.get_by_label("Kessler & Vane").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::OpenCollection {
                uri: "spotify:artist:1".into()
            }]
        );

        let mut state = sample();
        state.library.home = Load::Failed("could not reach Spotify".into());
        let window = crate::testing::window(Route::Home, state, false);
        assert!(window.query_by_label("could not reach Spotify").is_some());
        assert!(window.query_by_label("Your playlists").is_some());
    }

    #[test]
    fn home_shot() {
        if shots_wanted() {
            shot(&mut window(Route::Home, sample(), true), "home");
        }
    }
}
