//! The first screen: the user's recent and most-played music.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// What the page remembers between frames.
#[derive(Debug, Default)]
pub struct State {}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let (state, out) = (cx.state, &mut *cx.out);
    header(ui, "Home", "");
    if load_note(ui, &state.library.home, "Nothing here yet.") {
        return;
    }
    let Some(home) = state.library.home.ready() else {
        return;
    };
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (title, items) in [
                ("RECENTLY PLAYED", &home.recent),
                ("YOUR TOP TRACKS", &home.top_tracks),
                ("YOUR TOP ARTISTS", &home.top_artists),
            ] {
                ui.add_space(10.0);
                section_heading(ui, title);
                for (index, item) in items.iter().take(5).enumerate() {
                    let response = row(ui, &media_row(index, item, false, state), false);
                    if response.double_clicked() {
                        if is_container(item.kind) {
                            view.open(&item.uri, out);
                        } else {
                            out.push(AppCommand::Play {
                                uri: item.uri.clone(),
                            });
                        }
                    }
                }
            }
        });
}
