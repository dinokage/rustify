//! The bar at the bottom: scrubber, what is playing, transport and volume.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// What the player bar remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// Position being dragged to on the scrubber, until the drag ends.
    pub scrub_ms: Option<u64>,
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let now_ms = cx.now_ms;
    let cover = cx
        .state
        .playback
        .track
        .as_ref()
        .and_then(|track| track.cover(sp_core::CoverSize::Default))
        .and_then(|cover| cx.images.get(ui.ctx(), &cover.url));
    let cover = cover.as_ref();
    let (state, out) = (cx.state, &mut *cx.out);

    let playback = &state.playback;
    // Scrubber: the full width, above everything else in the bar.
    let duration = playback.duration_ms().filter(|d| *d > 0);
    let position = view
        .player
        .scrub_ms
        .unwrap_or_else(|| state.progress_ms(now_ms));
    let (bar, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::click_and_drag());
    let track = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
    ui.painter().rect_filled(track, CornerRadius::same(2), RULE);
    if let Some(duration) = duration {
        let ratio = (position as f32 / duration as f32).clamp(0.0, 1.0);
        let filled = Rect::from_min_max(
            track.min,
            pos2(track.left() + track.width() * ratio, track.bottom()),
        );
        ui.painter()
            .rect_filled(filled, CornerRadius::same(2), ACCENT);
        if response.hovered() || response.dragged() {
            ui.painter()
                .circle_filled(pos2(filled.right(), track.center().y), 6.0, FG);
        }
        let at =
            |x: f32| (((x - bar.left()) / bar.width()).clamp(0.0, 1.0) * duration as f32) as u64;
        if let Some(pointer) = response.interact_pointer_pos() {
            if response.dragged() {
                view.player.scrub_ms = Some(at(pointer.x));
            } else if response.clicked() {
                out.push(AppCommand::Seek {
                    position_ms: at(pointer.x),
                });
            }
        }
        // One seek when the drag ends, not one per pixel dragged over.
        if response.drag_stopped()
            && let Some(position_ms) = view.player.scrub_ms.take()
        {
            out.push(AppCommand::Seek { position_ms });
        }
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.set_height(60.0);
        let (art, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
        match cover {
            Some(texture) => {
                egui::Image::new(texture)
                    .corner_radius(CornerRadius::same(6))
                    .paint_at(ui, art);
            }
            None => {
                ui.painter().rect_filled(art, CornerRadius::same(6), RAISED);
            }
        }
        ui.add_space(4.0);
        let side = (ui.available_width() * 0.30).clamp(160.0, 360.0);
        ui.allocate_ui_with_layout(
            vec2(side, 56.0),
            Layout::top_down(Align::Min).with_main_justify(false),
            |ui| {
                ui.add_space(8.0);
                match &playback.track {
                    Some(track) => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(track.display_name()).size(14.5).strong(),
                            )
                            .truncate(),
                        );
                        let mut by = track.artist_line();
                        if let Some(album) = track.album.as_ref().and_then(|a| a.name.as_deref()) {
                            if !by.is_empty() {
                                by.push_str(" — ");
                            }
                            by.push_str(album);
                        }
                        ui.add(
                            egui::Label::new(RichText::new(by).size(12.5).color(DIM)).truncate(),
                        );
                    }
                    None => {
                        ui.label(RichText::new("Nothing playing").color(DIM));
                    }
                }
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            let mut volume = f32::from(playback.volume.unwrap_or(0));
            ui.spacing_mut().slider_width = 110.0;
            let slider = ui.add_enabled(
                playback.volume.is_some(),
                egui::Slider::new(&mut volume, 0.0..=100.0)
                    .show_value(false)
                    .trailing_fill(true),
            );
            if slider.changed() {
                out.push(AppCommand::SetVolume {
                    volume: volume.round() as u8,
                });
            }
            let label = ui.label(RichText::new("vol").size(12.0).color(DIM));
            // Names the slider for screen readers.
            slider.labelled_by(label.id);
            ui.add_space(10.0);
            let repeat = playback.options.repeat;
            let label = match repeat {
                RepeatMode::Off => "repeat",
                RepeatMode::Context => "repeat all",
                RepeatMode::Track => "repeat one",
            };
            if toggle(ui, label, repeat != RepeatMode::Off) {
                out.push(AppCommand::CycleRepeat);
            }
            if toggle(ui, "shuffle", playback.options.shuffle) {
                out.push(AppCommand::ToggleShuffle);
            }
            ui.add_space(10.0);
            let times = match duration {
                Some(duration) => format!("{} / {}", clock(position), clock(duration)),
                None => clock(position),
            };
            ui.label(RichText::new(times).size(12.5).color(SOFT).monospace());
            // What is left of the bar holds the transport, centred.
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add_space(12.0);
                if icon_button(ui, Icon::Previous, 30.0, None, "Previous") {
                    out.push(AppCommand::Previous);
                }
                let toggle = if playback.status.is_active() {
                    Icon::Pause
                } else {
                    Icon::Play
                };
                if icon_button(ui, toggle, 38.0, Some(ACCENT), "Play / pause") {
                    out.push(AppCommand::TogglePlayPause);
                }
                if icon_button(ui, Icon::Next, 30.0, None, "Next") {
                    out.push(AppCommand::Next);
                }
                if playback.status == PlaybackStatus::Buffering {
                    ui.label(RichText::new("buffering…").size(12.0).color(DIM));
                }
            });
        });
    });
}
