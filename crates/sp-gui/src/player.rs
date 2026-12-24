//! The bar at the bottom: what is playing, the transport with the scrubber,
//! and volume, devices and the side panels.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke, Ui,
    Vec2, pos2, vec2,
};
use sp_core::{AppCommand, CoverSize, Load, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

const HEIGHT: f32 = 68.0;
/// Narrower than this, the Lyrics and Queue buttons are left out.
const COMPACT: f32 = 1000.0;

/// What the player bar remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// Position being dragged to on the scrubber, until the drag ends.
    pub scrub_ms: Option<u64>,
    /// The track whose heart was last asked about.
    checked: Option<String>,
    /// The volume to go back to when un-muting.
    before_mute: Option<u8>,
}

/// Two crossing arrows, for shuffle.
fn paint_shuffle(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let (l, r, t, b) = (
        rect.left(),
        rect.right(),
        rect.top() + 2.0,
        rect.bottom() - 2.0,
    );
    painter.line_segment([pos2(l, t), pos2(r, b)], stroke);
    painter.line_segment([pos2(l, b), pos2(r, t)], stroke);
    for y in [t, b] {
        let tip = pos2(r, y);
        let inward = if y == t { 3.5 } else { -3.5 };
        painter.line_segment([tip, pos2(r - 4.0, y)], stroke);
        painter.line_segment([tip, pos2(r, y + inward)], stroke);
    }
}

/// A rounded loop with an arrow head, for repeat.
fn paint_repeat(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let body = rect.shrink2(vec2(0.0, 2.5));
    painter.rect_stroke(
        body,
        CornerRadius::same(4),
        stroke,
        egui::StrokeKind::Inside,
    );
    let tip = pos2(body.center().x + 3.0, body.top());
    painter.line_segment([tip, pos2(tip.x - 3.5, tip.y - 3.0)], stroke);
    painter.line_segment([tip, pos2(tip.x - 3.5, tip.y + 3.0)], stroke);
}

/// A small painted toggle of the transport row.
fn mode_button(
    ui: &mut Ui,
    name: &str,
    hint: &str,
    on: bool,
    paint: fn(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if response.hovered() {
        ui.painter().circle_filled(rect.center(), 14.0, HOVER);
    }
    let color = if on {
        ACCENT
    } else if response.hovered() {
        FG
    } else {
        DIM
    };
    paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(15.0, 14.0)),
        color,
    );
    response.on_hover_text(hint)
}

/// A loudspeaker, crossed out when muted.
fn paint_speaker(painter: &egui::Painter, rect: Rect, muted: bool, color: Color32) {
    let c = rect.center();
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(c.x - 7.0, c.y - 2.5),
            pos2(c.x - 3.5, c.y - 2.5),
            pos2(c.x + 0.5, c.y - 6.0),
            pos2(c.x + 0.5, c.y + 6.0),
            pos2(c.x - 3.5, c.y + 2.5),
            pos2(c.x - 7.0, c.y + 2.5),
        ],
        color,
        Stroke::NONE,
    ));
    let stroke = Stroke::new(1.5, color);
    if muted {
        painter.line_segment(
            [pos2(c.x + 3.0, c.y - 3.5), pos2(c.x + 8.0, c.y + 3.5)],
            stroke,
        );
        painter.line_segment(
            [pos2(c.x + 3.0, c.y + 3.5), pos2(c.x + 8.0, c.y - 3.5)],
            stroke,
        );
    } else {
        painter.line_segment(
            [pos2(c.x + 3.5, c.y - 3.0), pos2(c.x + 3.5, c.y + 3.0)],
            stroke,
        );
        painter.line_segment(
            [pos2(c.x + 6.5, c.y - 5.0), pos2(c.x + 6.5, c.y + 5.0)],
            stroke,
        );
    }
}

/// A slim slider that fills up to its handle. Returns the value a click or
/// drag asks for.
fn slim_slider(ui: &mut Ui, name: &str, ratio: f32, width: f32, enabled: bool) -> Option<f32> {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 16.0), Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, enabled, name));
    let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
    ui.painter().rect_filled(track, CornerRadius::same(2), RULE);
    let ratio = ratio.clamp(0.0, 1.0);
    let filled = Rect::from_min_max(
        track.min,
        pos2(track.left() + track.width() * ratio, track.bottom()),
    );
    let active = enabled && (response.hovered() || response.dragged());
    let fill = if active { ACCENT } else { SOFT };
    ui.painter()
        .rect_filled(filled, CornerRadius::same(2), fill);
    if active {
        ui.painter()
            .circle_filled(pos2(filled.right(), track.center().y), 5.5, FG);
    }
    if !enabled {
        return None;
    }
    let pointer = response.interact_pointer_pos()?;
    (response.clicked() || response.dragged())
        .then(|| ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0))
}

/// The cover, the titles and the heart.
fn playing(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, width: f32) {
    let track = cx.state.playback.track.as_ref();
    ui.allocate_ui_with_layout(
        vec2(width, HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            let (art, response) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Show now playing")
            });
            let texture = track
                .and_then(|t| t.cover(CoverSize::Default))
                .and_then(|cover| cx.images.get(ui.ctx(), &cover.url));
            picture(ui, art, texture.as_ref(), 6);
            if response.on_hover_text("Show now playing").clicked() {
                view.fullscreen = !view.fullscreen;
            }
            let Some(track) = track else {
                ui.label(RichText::new("Nothing playing").color(DIM));
                return;
            };
            let heart_width = 34.0;
            let text_width = (ui.available_width() - heart_width).max(40.0);
            let (text, _) = ui.allocate_exact_size(vec2(text_width, 40.0), Sense::hover());
            text_in(ui, text, Align2::LEFT_TOP, track.display_name(), 14.5, FG);
            let mut by = track.artist_line();
            if let Some(album) = track.album.as_ref().and_then(|a| a.name.as_deref()) {
                if !by.is_empty() {
                    by.push_str(" — ");
                }
                by.push_str(album);
            }
            text_in(ui, text, Align2::LEFT_BOTTOM, &by, 12.5, DIM);
            let saved = cx.state.library.saved.get(&track.uri).copied();
            // Ask once per track whether it is liked.
            if saved.is_none() && view.player.checked.as_deref() != Some(track.uri.as_str()) {
                view.player.checked = Some(track.uri.clone());
                cx.out.push(AppCommand::CheckSaved {
                    uris: vec![track.uri.clone()],
                });
            }
            if heart_button(ui, saved, 28.0, "this track") {
                cx.out.push(AppCommand::SetSaved {
                    uri: track.uri.clone(),
                    saved: saved != Some(true),
                });
            }
        },
    );
}

/// The transport buttons over the scrubber.
fn transport(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, width: f32) {
    let playback = &cx.state.playback;
    ui.allocate_ui_with_layout(vec2(width, HEIGHT), Layout::top_down(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        // The five buttons, centred as a group.
        let group = 28.0 + 30.0 + 40.0 + 30.0 + 28.0 + 4.0 * 10.0;
        ui.allocate_ui_with_layout(
            vec2(group, 40.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let shuffle = playback.options.shuffle;
                let hint = if shuffle {
                    "Shuffle: on"
                } else {
                    "Shuffle: off"
                };
                if mode_button(ui, "shuffle", hint, shuffle, paint_shuffle).clicked() {
                    cx.out.push(AppCommand::ToggleShuffle);
                }
                if icon_button(ui, Icon::Previous, 30.0, None, "Previous") {
                    cx.out.push(AppCommand::Previous);
                }
                let icon = if playback.status.is_active() {
                    Icon::Pause
                } else {
                    Icon::Play
                };
                if icon_button(ui, icon, 40.0, Some(ACCENT), "Play / pause") {
                    cx.out.push(AppCommand::TogglePlayPause);
                }
                if icon_button(ui, Icon::Next, 30.0, None, "Next") {
                    cx.out.push(AppCommand::Next);
                }
                let repeat = playback.options.repeat;
                let hint = match repeat {
                    RepeatMode::Off => "Repeat: off",
                    RepeatMode::Context => "Repeat: all",
                    RepeatMode::Track => "Repeat: one",
                };
                let response =
                    mode_button(ui, "repeat", hint, repeat != RepeatMode::Off, paint_repeat);
                if repeat == RepeatMode::Track {
                    // A "1" inside the loop says it is this one track.
                    ui.painter().text(
                        response.rect.center(),
                        Align2::CENTER_CENTER,
                        "1",
                        FontId::proportional(8.5),
                        ACCENT,
                    );
                }
                if response.clicked() {
                    cx.out.push(AppCommand::CycleRepeat);
                }
            },
        );
        // Elapsed time, the scrubber, the duration.
        let duration = playback.duration_ms().filter(|d| *d > 0);
        let position = view
            .player
            .scrub_ms
            .unwrap_or_else(|| cx.state.progress_ms(cx.now_ms));
        ui.allocate_ui_with_layout(
            vec2(width.min(640.0), 18.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let time = |ui: &mut Ui, text: String, align: Align2| {
                    let (rect, _) = ui.allocate_exact_size(vec2(40.0, 16.0), Sense::hover());
                    let anchor = if align == Align2::RIGHT_CENTER {
                        pos2(rect.right(), rect.center().y)
                    } else {
                        pos2(rect.left(), rect.center().y)
                    };
                    ui.painter()
                        .text(anchor, align, text, FontId::monospace(11.5), SOFT);
                };
                time(ui, clock(position), Align2::RIGHT_CENTER);
                let bar = (ui.available_width() - 48.0).max(40.0);
                let ratio = duration.map_or(0.0, |d| position as f32 / d as f32);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(bar, 16.0), Sense::click_and_drag());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Slider, duration.is_some(), "Position")
                });
                let track = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
                ui.painter().rect_filled(track, CornerRadius::same(2), RULE);
                let filled = Rect::from_min_max(
                    track.min,
                    pos2(
                        track.left() + track.width() * ratio.clamp(0.0, 1.0),
                        track.bottom(),
                    ),
                );
                let active = response.hovered() || response.dragged();
                let fill = if active { ACCENT } else { SOFT };
                ui.painter()
                    .rect_filled(filled, CornerRadius::same(2), fill);
                if active && duration.is_some() {
                    ui.painter()
                        .circle_filled(pos2(filled.right(), track.center().y), 5.5, FG);
                }
                if let Some(duration) = duration {
                    let at = |x: f32| {
                        (((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * duration as f32)
                            as u64
                    };
                    if let Some(pointer) = response.interact_pointer_pos() {
                        if response.dragged() {
                            view.player.scrub_ms = Some(at(pointer.x));
                        } else if response.clicked() {
                            cx.out.push(AppCommand::Seek {
                                position_ms: at(pointer.x),
                            });
                        }
                    }
                    // One seek when the drag ends, not one per pixel.
                    if response.drag_stopped()
                        && let Some(position_ms) = view.player.scrub_ms.take()
                    {
                        cx.out.push(AppCommand::Seek { position_ms });
                    }
                }
                time(
                    ui,
                    duration.map(clock).unwrap_or_default(),
                    Align2::LEFT_CENTER,
                );
            },
        );
    });
}

/// A flat text button of the right-hand group, lit while its panel is open.
fn link(ui: &mut Ui, text: &str, on: bool) -> bool {
    let color = if on { ACCENT } else { SOFT };
    ui.add(egui::Button::new(RichText::new(text).size(12.5).color(color)).frame(false))
        .clicked()
}

/// The list behind the device button.
fn device_menu(ui: &mut Ui, cx: &mut Cx<'_>) {
    ui.set_min_width(240.0);
    section_heading(ui, "PLAY ON");
    match &cx.state.library.devices {
        Load::Ready(devices) if devices.is_empty() => note(ui, "No devices are online.", DIM),
        Load::Ready(devices) => {
            for device in devices {
                let color = if device.is_active { ACCENT } else { FG };
                let label =
                    RichText::new(format!("{} · {}", device.name, device.kind)).color(color);
                let button =
                    ui.add_enabled(device.id.is_some(), egui::Button::new(label).frame(false));
                if let (true, Some(device_id)) = (button.clicked(), &device.id) {
                    cx.out.push(AppCommand::TransferPlayback {
                        device_id: device_id.clone(),
                    });
                    ui.close();
                }
            }
        }
        Load::Failed(reason) => note(ui, reason, ERROR),
        Load::Loading | Load::Idle => note(ui, "Looking for devices…", DIM),
    }
    ui.add_space(4.0);
    if ui.small_button("Refresh").clicked() {
        cx.out.push(AppCommand::LoadDevices);
    }
}

/// Panels, devices and volume.
fn extras(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, width: f32, compact: bool) {
    let playback = &cx.state.playback;
    ui.allocate_ui_with_layout(
        vec2(width, HEIGHT),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if link(ui, "Mini", false) {
                view.mini = true;
            }
            if link(ui, "Panel", view.show_now_playing) {
                view.show_now_playing = !view.show_now_playing;
            }
            let volume = playback.volume;
            if let Some(ratio) = slim_slider(
                ui,
                "Volume",
                f32::from(volume.unwrap_or(0)) / 100.0,
                if compact { 80.0 } else { 104.0 },
                volume.is_some(),
            ) {
                cx.out.push(AppCommand::SetVolume {
                    volume: (ratio * 100.0).round() as u8,
                });
            }
            let muted = volume == Some(0);
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
            let name = if muted { "Unmute" } else { "Mute" };
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            let color = if response.hovered() { FG } else { SOFT };
            paint_speaker(ui.painter(), rect, muted, color);
            if response.on_hover_text(name).clicked() {
                match (volume, view.player.before_mute.take()) {
                    (Some(0), before) => cx.out.push(AppCommand::SetVolume {
                        volume: before.unwrap_or(50),
                    }),
                    (Some(now), _) => {
                        view.player.before_mute = Some(now);
                        cx.out.push(AppCommand::SetVolume { volume: 0 });
                    }
                    (None, _) => {}
                }
            }
            let device = cx
                .state
                .device
                .as_ref()
                .map_or("Devices", |device| device.device_name.as_str());
            let active = cx.state.device.as_ref().is_some_and(|d| d.is_active);
            let label = RichText::new(device)
                .size(12.5)
                .color(if active { ACCENT } else { SOFT });
            let button =
                egui::containers::menu::MenuButton::new(label).ui(ui, |ui| device_menu(ui, cx));
            if button.0.clicked() {
                cx.out.push(AppCommand::LoadDevices);
            }
            if !compact {
                if link(ui, "Queue", view.route == Route::Queue) {
                    view.go(Route::Queue, cx.out);
                }
                if link(ui, "Lyrics", view.route == Route::Lyrics) {
                    view.go(Route::Lyrics, cx.out);
                }
            }
        },
    );
}

/// The size the window takes as a mini player.
pub const MINI_SIZE: Vec2 = vec2(400.0, 132.0);

/// The whole window as a mini player: the cover, the titles, the transport
/// and a slim scrubber.
pub fn mini(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let playback = &cx.state.playback;
    let track = playback.track.as_ref();
    ui.horizontal(|ui| {
        let (art, _) = ui.allocate_exact_size(Vec2::splat(100.0), Sense::hover());
        let texture = track
            .and_then(|t| t.cover(CoverSize::Default))
            .and_then(|cover| cx.images.get(ui.ctx(), &cover.url));
        picture(ui, art, texture.as_ref(), 8);
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let (text, _) =
                ui.allocate_exact_size(vec2(ui.available_width() - 4.0, 38.0), Sense::hover());
            match track {
                Some(track) => {
                    text_in(ui, text, Align2::LEFT_TOP, track.display_name(), 14.5, FG);
                    text_in(
                        ui,
                        text,
                        Align2::LEFT_BOTTOM,
                        &track.artist_line(),
                        12.5,
                        DIM,
                    );
                }
                None => text_in(ui, text, Align2::LEFT_CENTER, "Nothing playing", 13.5, DIM),
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if icon_button(ui, Icon::Previous, 28.0, None, "Previous") {
                    cx.out.push(AppCommand::Previous);
                }
                let icon = if playback.status.is_active() {
                    Icon::Pause
                } else {
                    Icon::Play
                };
                if icon_button(ui, icon, 34.0, Some(ACCENT), "Play / pause") {
                    cx.out.push(AppCommand::TogglePlayPause);
                }
                if icon_button(ui, Icon::Next, 28.0, None, "Next") {
                    cx.out.push(AppCommand::Next);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if link(ui, "Expand", false) {
                        view.mini = false;
                    }
                });
            });
            let duration = playback.duration_ms().filter(|d| *d > 0);
            let position = cx.state.progress_ms(cx.now_ms);
            let ratio = duration.map_or(0.0, |d| position as f32 / d as f32);
            let width = ui.available_width() - 4.0;
            if let (Some(to), Some(duration)) = (
                slim_slider(ui, "Position", ratio, width, duration.is_some()),
                duration,
            ) {
                cx.out.push(AppCommand::Seek {
                    position_ms: (to * duration as f32) as u64,
                });
            }
        });
    });
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let total = ui.available_width();
    let compact = total < COMPACT;
    let right = if compact { 290.0 } else { 390.0 };
    let left = (total * 0.27).clamp(190.0, 360.0);
    let centre = (total - left - right - 16.0).max(200.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        playing(ui, view, cx, left);
        transport(ui, view, cx, centre);
        extras(ui, view, cx, right, compact);
    });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::testing::{part, sample, sent, shot, shots_wanted};

    fn bar(width: f32, render: bool) -> crate::testing::Window {
        part(View::default(), sample(), render, (width, 100.0), show)
    }

    #[test]
    fn the_transport_the_heart_and_the_extras_send_intents() {
        let mut window = bar(1280.0, false);
        // Track 2 is liked in the sample, so nothing is asked.
        assert!(sent(&mut window).is_empty());
        for (label, expected) in [
            ("Previous", AppCommand::Previous),
            ("Play / pause", AppCommand::TogglePlayPause),
            ("Next", AppCommand::Next),
            ("shuffle", AppCommand::ToggleShuffle),
            ("repeat", AppCommand::CycleRepeat),
            (
                "Remove this track from your library",
                AppCommand::SetSaved {
                    uri: "spotify:track:2".into(),
                    saved: false,
                },
            ),
            ("Mute", AppCommand::SetVolume { volume: 0 }),
        ] {
            window.get_by_label(label).click();
            assert_eq!(sent(&mut window), vec![expected], "{label}");
        }
        window.get_by_label("Queue").click();
        sent(&mut window);
        assert_eq!(window.state().view.route, Route::Queue);
        window.get_by_label("Panel").click();
        sent(&mut window);
        assert!(!window.state().view.show_now_playing);
        window.get_by_label("Show now playing").click();
        sent(&mut window);
        assert!(window.state().view.fullscreen);
    }

    #[test]
    fn an_unknown_heart_is_asked_about_once_and_nothing_playing_is_said() {
        let mut state = sample();
        state.library.saved.clear();
        let mut window = part(View::default(), state, false, (1280.0, 100.0), show);
        let first = sent(&mut window);
        assert_eq!(
            first,
            vec![AppCommand::CheckSaved {
                uris: vec!["spotify:track:2".into()]
            }]
        );
        assert!(sent(&mut window).is_empty());

        let mut state = sample();
        state.playback.track = None;
        let window = part(View::default(), state, false, (1280.0, 100.0), show);
        assert!(window.query_by_label("Nothing playing").is_some());
        assert!(window.query_by_label("Play / pause").is_some());
    }

    #[test]
    fn a_narrow_bar_drops_the_panel_links() {
        let window = bar(820.0, false);
        assert!(window.query_by_label("Queue").is_none());
        assert!(window.query_by_label("Next").is_some());
        assert!(window.query_by_label("Volume").is_some());
    }

    #[test]
    fn the_mini_player_keeps_the_transport_and_can_be_left() {
        let view = View {
            mini: true,
            ..View::default()
        };
        let size = (MINI_SIZE.x, MINI_SIZE.y);
        let mut window = part(view, sample(), false, size, mini);
        assert!(sent(&mut window).is_empty());
        window.get_by_label("Next").click();
        assert_eq!(sent(&mut window), vec![AppCommand::Next]);
        window.get_by_label("Play / pause").click();
        assert_eq!(sent(&mut window), vec![AppCommand::TogglePlayPause]);
        window.get_by_label("Expand").click();
        sent(&mut window);
        assert!(!window.state().view.mini);
        // And the full bar has the way in.
        let mut full = bar(1280.0, false);
        full.get_by_label("Mini").click();
        sent(&mut full);
        assert!(full.state().view.mini);
    }

    #[test]
    fn player_shot() {
        if shots_wanted() {
            shot(&mut bar(1280.0, true), "player");
            shot(&mut bar(820.0, true), "player_narrow");
            let size = (MINI_SIZE.x, MINI_SIZE.y);
            shot(
                &mut part(View::default(), sample(), true, size, mini),
                "player_mini",
            );
        }
    }
}
