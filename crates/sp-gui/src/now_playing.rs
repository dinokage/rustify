//! The Now Playing panel on the right, and its full-window version.

use eframe::egui::{
    self, Align, Align2, Color32, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
    pos2, vec2,
};
use sp_core::{AppCommand, CoverSize, Load, Track};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// Narrower than this, the full-window view shows the cover alone.
const TWO_COLUMNS: f32 = 760.0;
const QUEUE_PREVIEW: usize = 5;

/// What the panel remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// Lyrics were asked for when the full-window view opened.
    asked_lyrics: bool,
    /// The lyric line last scrolled to.
    line: Option<usize>,
}

fn cover_url(track: &Track) -> Option<&str> {
    track
        .cover(CoverSize::Large)
        .map(|cover| cover.url.as_str())
}

/// A painted "x" for closing a panel.
fn close_button(ui: &mut Ui, name: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if response.hovered() {
        ui.painter().circle_filled(rect.center(), 12.0, HOVER);
    }
    let (c, s) = (rect.center(), 4.5);
    let stroke = Stroke::new(1.6, if response.hovered() { FG } else { SOFT });
    ui.painter()
        .line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], stroke);
    ui.painter()
        .line_segment([pos2(c.x - s, c.y + s), pos2(c.x + s, c.y - s)], stroke);
    response.on_hover_text(name).clicked()
}

/// Text that behaves like a link.
fn text_link(ui: &mut Ui, text: &str, size: f32, color: Color32) -> bool {
    ui.add(
        egui::Label::new(RichText::new(text).size(size).color(color))
            .truncate()
            .sense(Sense::click()),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
}

/// The artists and the album of a track, each opening its page.
fn credits(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, track: &Track, size: f32) {
    for artist in &track.artists {
        if let Some(name) = &artist.name
            && text_link(ui, name, size, SOFT)
        {
            view.open(&artist.uri, cx.out);
        }
    }
    if let Some(album) = &track.album
        && let Some(name) = &album.name
        && text_link(ui, name, size - 1.5, DIM)
    {
        view.open(&album.uri, cx.out);
    }
}

/// The panel on the right of the window.
pub fn panel(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Now playing").size(13.5).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if close_button(ui, "Close panel") {
                view.show_now_playing = false;
            }
        });
    });
    ui.add_space(6.0);
    let state = cx.state;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let edge = ui.available_width().min(320.0);
            let (art, response) = ui.allocate_exact_size(Vec2::splat(edge), Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Show full window")
            });
            let Some(track) = &state.playback.track else {
                picture(ui, art, None, 8);
                note(ui, "Nothing playing", DIM);
                return;
            };
            let texture = cover_url(track).and_then(|url| cx.images.get_large(ui.ctx(), url));
            picture(ui, art, texture.as_ref(), 8);
            if response.clicked() {
                view.fullscreen = true;
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let saved = state.library.saved.get(&track.uri).copied();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if heart_button(ui, saved, 28.0, "the playing track") {
                        cx.out.push(AppCommand::SetSaved {
                            uri: track.uri.clone(),
                            saved: saved != Some(true),
                        });
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(track.display_name()).size(18.0).strong(),
                            )
                            .truncate(),
                        );
                    });
                });
            });
            credits(ui, view, cx, track, 13.5);
            if let Some(context) = &state.playback.context_uri {
                ui.add_space(12.0);
                section_heading(ui, "PLAYING FROM");
                let label = match context.split(':').nth(1) {
                    Some("playlist") => "Open playlist",
                    Some("album") => "Open album",
                    Some("artist") => "Open artist",
                    Some("show") => "Open podcast",
                    _ => "Open",
                };
                if ui.button(label).clicked() {
                    view.open(context, cx.out);
                }
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                section_heading(ui, "NEXT IN QUEUE");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Open queue").clicked() {
                        view.go(Route::Queue, cx.out);
                    }
                });
            });
            if state.queue.upcoming.is_empty() {
                note(ui, "Nothing queued", DIM);
            }
            for queued in state.queue.upcoming.iter().take(QUEUE_PREVIEW) {
                let track = &queued.track;
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        format!("Next: {}", track.display_name()),
                    )
                });
                if response.hovered() {
                    ui.painter()
                        .rect_filled(rect, eframe::egui::CornerRadius::same(6), HOVER);
                }
                let inner = rect.shrink2(vec2(8.0, 4.0));
                text_in(ui, inner, Align2::LEFT_TOP, track.display_name(), 13.5, FG);
                text_in(
                    ui,
                    inner,
                    Align2::LEFT_BOTTOM,
                    &track.artist_line(),
                    12.0,
                    DIM,
                );
                if response.double_clicked() {
                    cx.out.push(AppCommand::Play {
                        uri: track.uri.clone(),
                    });
                }
            }
        });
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

/// The lyrics column of the full-window view.
fn lyrics(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let state = cx.state;
    let message = |ui: &mut Ui, text: &str| {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| ui.label(RichText::new(text).size(15.0).color(DIM)));
    };
    let lyrics = match &state.library.lyrics {
        Load::Ready(lyrics) => lyrics,
        Load::Failed(reason) => return message(ui, reason),
        Load::Loading | Load::Idle => return message(ui, "Looking for lyrics…"),
    };
    if lyrics.lines.is_empty() {
        return message(
            ui,
            if lyrics.instrumental {
                "This track is instrumental."
            } else {
                "No lyrics were found for this track."
            },
        );
    }
    let current = lyrics.current_line(state.progress_ms(cx.now_ms));
    // Scroll only when the line changes, or the view never comes to rest.
    let follow = current.filter(|line| view.now_playing.line != Some(*line));
    view.now_playing.line = current;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            for (index, line) in lyrics.lines.iter().enumerate() {
                let text = if line.text.is_empty() {
                    "· · ·"
                } else {
                    &line.text
                };
                let text = match current {
                    Some(now) if index == now => RichText::new(text).size(24.0).strong().color(FG),
                    Some(now) if index < now => RichText::new(text).size(19.0).color(DIM),
                    _ => RichText::new(text).size(19.0).color(SOFT),
                };
                let response = ui.add(egui::Label::new(text).sense(Sense::click()));
                if follow == Some(index) {
                    response.scroll_to_me(Some(Align::Center));
                }
                if let (true, Some(position_ms)) = (response.clicked(), line.time_ms) {
                    cx.out.push(AppCommand::Seek { position_ms });
                }
            }
        });
}

/// The view that covers the main area.
pub fn fullscreen(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let state = cx.state;
    if !view.now_playing.asked_lyrics {
        view.now_playing.asked_lyrics = true;
        cx.out.push(AppCommand::LoadLyrics);
    }
    let track = state.playback.track.as_ref();
    // A wash of the cover's colour, fading downwards.
    let area = ui.max_rect().expand2(vec2(22.0, 16.0));
    if let Some(tint) = track
        .and_then(cover_url)
        .and_then(|url| cx.images.tint(url))
    {
        let bands = 32;
        for band in 0..bands {
            let t = band as f32 / bands as f32;
            let strip = Rect::from_min_max(
                pos2(area.left(), area.top() + area.height() * t),
                pos2(
                    area.right(),
                    area.top() + area.height() * (t + 1.0 / bands as f32) + 0.5,
                ),
            );
            ui.painter().rect_filled(
                strip,
                eframe::egui::CornerRadius::ZERO,
                wash(tint, 0.35 * (1.0 - t)),
            );
        }
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("Now playing").size(13.5).color(SOFT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if close_button(ui, "Close") {
                view.fullscreen = false;
                view.now_playing.asked_lyrics = false;
            }
        });
    });
    let Some(track) = track else {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| ui.label(RichText::new("Nothing playing").size(18.0).color(DIM)));
        return;
    };
    let two = ui.available_width() >= TWO_COLUMNS;
    let left = if two {
        ui.available_width() * 0.46
    } else {
        ui.available_width()
    };
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(left, height), Layout::top_down(Align::Center), |ui| {
            let edge = (height - 150.0).min(left - 40.0).clamp(120.0, 520.0);
            ui.add_space(((height - edge - 130.0) / 2.0).max(8.0));
            let (art, _) = ui.allocate_exact_size(Vec2::splat(edge), Sense::hover());
            let texture = cover_url(track).and_then(|url| cx.images.get_large(ui.ctx(), url));
            picture(ui, art, texture.as_ref(), 10);
            ui.add_space(16.0);
            ui.add(
                egui::Label::new(RichText::new(track.display_name()).size(26.0).strong())
                    .truncate(),
            );
            credits(ui, view, cx, track, 16.0);
        });
        if two {
            ui.add_space(24.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), height),
                Layout::top_down(Align::Min),
                |ui| lyrics(ui, view, cx),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::testing::{part, sample, sent, shot, shots_wanted};

    fn with_credits() -> sp_core::AppState {
        let mut state = sample();
        let track = state.playback.track.as_mut().unwrap();
        track.artists = vec![sp_core::EntityRef {
            uri: "spotify:artist:1".into(),
            name: Some("Kessler & Vane".into()),
        }];
        track.album = Some(sp_core::EntityRef {
            uri: "spotify:album:1".into(),
            name: Some("Afterhours Atlas".into()),
        });
        state.playback.context_uri = Some("spotify:playlist:0".into());
        state
    }

    #[test]
    fn the_panel_links_to_the_artist_the_album_the_context_and_the_queue() {
        let mut window = part(
            View::default(),
            with_credits(),
            false,
            (300.0, 760.0),
            panel,
        );
        assert!(sent(&mut window).is_empty());
        for (label, uri) in [
            ("Kessler & Vane", "spotify:artist:1"),
            ("Afterhours Atlas", "spotify:album:1"),
            ("Open playlist", "spotify:playlist:0"),
        ] {
            window.get_by_label(label).click();
            assert_eq!(
                sent(&mut window),
                vec![AppCommand::OpenCollection { uri: uri.into() }],
                "{label}"
            );
        }
        window
            .get_by_label("Remove the playing track from your library")
            .click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::SetSaved {
                uri: "spotify:track:2".into(),
                saved: false
            }]
        );
        assert!(window.query_by_label("Next: Slow Orbit").is_some());
        window.get_by_label("Open queue").click();
        sent(&mut window);
        assert_eq!(window.state().view.route, Route::Queue);
        window.get_by_label("Close panel").click();
        sent(&mut window);
        assert!(!window.state().view.show_now_playing);
    }

    #[test]
    fn the_full_view_asks_for_lyrics_once_and_a_line_seeks() {
        let mut window = part(
            View::default(),
            with_credits(),
            false,
            (1100.0, 640.0),
            fullscreen,
        );
        // Asked on the first frame; the harness has run several since.
        let first = std::mem::take(&mut window.state_mut().sent);
        assert_eq!(first, vec![AppCommand::LoadLyrics]);
        assert!(sent(&mut window).is_empty());
        window.get_by_label("A line of the song, number 3").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::Seek {
                position_ms: 40_000
            }]
        );

        let mut state = sample();
        state.playback.track = None;
        let window = part(View::default(), state, false, (1100.0, 640.0), fullscreen);
        assert!(window.query_by_label("Nothing playing").is_some());
    }

    #[test]
    fn now_playing_shot() {
        if shots_wanted() {
            let mut panel = part(View::default(), with_credits(), true, (300.0, 760.0), panel);
            shot(&mut panel, "now_playing_panel");
            let mut full = part(
                View::default(),
                with_credits(),
                true,
                (1100.0, 640.0),
                fullscreen,
            );
            shot(&mut full, "now_playing_full");
        }
    }
}
