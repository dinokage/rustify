//! The library on the left: liked songs, playlists, albums and artists.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// What the sidebar remembers between frames.
#[derive(Debug, Default)]
pub struct State {}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let (state, out) = (cx.state, &mut *cx.out);

    let library = &state.library;
    let open = library.collection.ready().map(|c| c.uri.as_str());
    let side_row = |ui: &mut Ui, name: &str, is_open: bool| -> egui::Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), SIDE_ROW_HEIGHT), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        if is_open || response.hovered() {
            let fill = if is_open { RAISED } else { HOVER };
            ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
        }
        let color = if is_open { FG } else { SOFT };
        text_in(
            ui,
            rect.shrink2(vec2(10.0, 0.0)),
            Align2::LEFT_CENTER,
            name,
            13.5,
            color,
        );
        response
    };
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new("LIBRARY").size(11.0).color(DIM));
            if side_row(ui, "Liked Songs", open == Some(LIKED_SONGS_URI)).clicked() {
                view.open_liked(out);
            }
            for (title, list) in [
                ("PLAYLISTS", &library.playlists),
                ("ALBUMS", &library.albums),
                ("ARTISTS", &library.artists),
            ] {
                ui.add_space(10.0);
                let count = list.ready().map_or(0, Vec::len);
                let heading = RichText::new(format!("{title}  {count}"))
                    .size(11.0)
                    .color(DIM);
                egui::CollapsingHeader::new(heading)
                    .id_salt(title)
                    .default_open(true)
                    .show(ui, |ui| match list {
                        Load::Ready(items) => {
                            for item in items {
                                let response =
                                    side_row(ui, &item.name, open == Some(item.uri.as_str()));
                                if response.clicked() {
                                    view.open(&item.uri, out);
                                }
                                response.context_menu(|ui| {
                                    if ui.button("Play").clicked() {
                                        out.push(AppCommand::Play {
                                            uri: item.uri.clone(),
                                        });
                                        ui.close();
                                    }
                                });
                            }
                        }
                        Load::Loading => note(ui, "Loading…", DIM),
                        Load::Failed(reason) => note(ui, reason, ERROR),
                        Load::Idle => {}
                    });
            }
        });
}
