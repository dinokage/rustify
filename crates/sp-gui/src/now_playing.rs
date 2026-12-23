//! The Now Playing panel on the right, and its full-window version.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// What the panel remembers between frames.
#[derive(Debug, Default)]
pub struct State {}

fn large_cover(ui: &mut Ui, cx: &mut Cx<'_>, edge: f32) {
    let cover = cx
        .state
        .playback
        .track
        .as_ref()
        .and_then(|track| track.cover(sp_core::CoverSize::Large))
        .and_then(|cover| cx.images.get_large(ui.ctx(), &cover.url));
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(edge), Sense::hover());
    picture(ui, rect, cover.as_ref(), 8);
}

fn titles(ui: &mut Ui, cx: &Cx<'_>, size: f32) {
    match &cx.state.playback.track {
        Some(track) => {
            ui.add(
                egui::Label::new(RichText::new(track.display_name()).size(size).strong())
                    .truncate(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(track.artist_line())
                        .size(size * 0.72)
                        .color(SOFT),
                )
                .truncate(),
            );
        }
        None => {
            ui.label(RichText::new("Nothing playing").color(DIM));
        }
    }
}

/// The panel on the right of the window.
pub fn panel(ui: &mut Ui, _view: &mut View, cx: &mut Cx<'_>) {
    section_heading(ui, "NOW PLAYING");
    ui.add_space(6.0);
    let edge = ui.available_width().min(320.0);
    large_cover(ui, cx, edge);
    ui.add_space(8.0);
    titles(ui, cx, 16.0);
}

/// The view that covers the main area.
pub fn fullscreen(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    ui.horizontal(|ui| {
        header(ui, "Now playing", "");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Close").clicked() {
                view.fullscreen = false;
            }
        });
    });
    ui.add_space(12.0);
    let edge = (ui.available_height() - 90.0)
        .min(ui.available_width())
        .clamp(120.0, 520.0);
    ui.vertical_centered(|ui| {
        large_cover(ui, cx, edge);
        ui.add_space(12.0);
        titles(ui, cx, 22.0);
    });
}
