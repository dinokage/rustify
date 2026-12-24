//! An artist: who they are, then their albums as a grid.

use eframe::egui::{self, Align2, Rect, RichText, ScrollArea, Sense, Ui, Vec2, pos2, vec2};
use sp_core::AppCommand;

use crate::nav::{Cx, View};
use crate::pages::home::{CARD, card_grid};
use crate::theme::*;

const PORTRAIT: f32 = 160.0;

/// Draws the open collection, which is an artist.
pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let state = cx.state;
    let Some(artist) = state.library.collection.ready() else {
        header(ui, "Artist", "");
        load_note(ui, &state.library.collection, "Nothing open.");
        return;
    };
    // Ask once whether this artist is followed.
    let saved = state.library.saved.get(&artist.uri).copied();
    if saved.is_none() && view.home.asked_artist.as_deref() != Some(artist.uri.as_str()) {
        view.home.asked_artist = Some(artist.uri.clone());
        cx.out.push(AppCommand::CheckSaved {
            uris: vec![artist.uri.clone()],
        });
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), PORTRAIT), Sense::hover());
            let portrait = Rect::from_min_size(rect.min, Vec2::splat(PORTRAIT));
            let texture = artist
                .image
                .as_deref()
                .and_then(|url| cx.images.get_large(ui.ctx(), url));
            picture(ui, portrait, texture.as_ref(), 80);
            let text = Rect::from_min_max(
                pos2(portrait.right() + 24.0, rect.top() + 34.0),
                pos2(rect.right(), rect.bottom() - 34.0),
            );
            text_in(ui, text, Align2::LEFT_TOP, "ARTIST", 11.0, SOFT);
            text_in(ui, text, Align2::LEFT_CENTER, &artist.name, 34.0, FG);
            text_in(
                ui,
                text,
                Align2::LEFT_BOTTOM,
                &collection_meta(artist),
                13.5,
                SOFT,
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if icon_button(ui, Icon::Play, 46.0, Some(ACCENT), "Play") {
                    cx.out.push(AppCommand::Play {
                        uri: artist.uri.clone(),
                    });
                }
                ui.add_space(6.0);
                let label = if saved == Some(true) {
                    "Following"
                } else {
                    "Follow"
                };
                let color = if saved == Some(true) { ACCENT } else { FG };
                let follow = egui::Button::new(RichText::new(label).color(color))
                    .corner_radius(eframe::egui::CornerRadius::same(14));
                if ui.add(follow).clicked() {
                    cx.out.push(AppCommand::SetSaved {
                        uri: artist.uri.clone(),
                        saved: saved != Some(true),
                    });
                }
            });
            ui.add_space(14.0);
            if artist.items.is_empty() {
                note(ui, "No albums.", DIM);
                return;
            }
            ui.label(RichText::new("Albums").size(18.0).strong());
            ui.add_space(4.0);
            card_grid(ui, view, cx, &artist.items);
            // The end of the grid is on screen: time for the next page.
            let end_visible =
                ui.is_rect_visible(Rect::from_min_size(ui.cursor().min, vec2(CARD, 1.0)));
            if end_visible && artist.next_offset.is_some() && !artist.loading_more {
                cx.out.push(AppCommand::LoadMoreCollection);
            }
            if artist.loading_more {
                note(ui, "Loading more…", DIM);
            }
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;
    use sp_core::{Collection, EntityKind, Load};

    use super::*;
    use crate::nav::Route;
    use crate::testing::{item, sample, sent, shot, shots_wanted, window};

    fn artist_state(next_offset: Option<u32>) -> sp_core::AppState {
        let mut state = sample();
        state.library.collection = Load::Ready(Collection {
            uri: "spotify:artist:9".into(),
            kind: EntityKind::Artist,
            name: "Mira Solen".into(),
            items: (0..12)
                .map(|n| {
                    item(
                        EntityKind::Album,
                        n,
                        &format!("Record {n}"),
                        "Mira Solen · 2024",
                    )
                })
                .collect(),
            total: Some(12),
            next_offset,
            ..Default::default()
        });
        state
    }

    fn route() -> Route {
        Route::Collection("spotify:artist:9".into())
    }

    #[test]
    fn the_follow_state_is_asked_once_and_the_buttons_and_albums_work() {
        let mut window = window(route(), artist_state(None), false);
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::CheckSaved {
                uris: vec!["spotify:artist:9".into()]
            }]
        );
        assert!(sent(&mut window).is_empty());
        window.get_by_label("Follow").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::SetSaved {
                uri: "spotify:artist:9".into(),
                saved: true
            }]
        );
        window.get_by_label("Play").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::Play {
                uri: "spotify:artist:9".into()
            }]
        );
        window.get_by_label("Record 1, Mira Solen · 2024").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::OpenCollection {
                uri: "spotify:album:1".into()
            }]
        );
    }

    #[test]
    fn artist_shot() {
        if shots_wanted() {
            shot(&mut window(route(), artist_state(None), true), "artist");
        }
    }
}
