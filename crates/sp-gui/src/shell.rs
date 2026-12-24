//! The window's frame: the top bar, the panels and which page is shown.

use eframe::egui::{self, Align, Color32, Frame, Key, Layout, Margin, RichText, Sense, Ui, Vec2};
use sp_core::{AppCommand, AuthState, EntityKind, SoloistStatus};

use crate::nav::{Cx, Route, View};
use crate::theme::*;
use crate::{now_playing, pages, player, sidebar};

const SEEK_STEP_MS: i64 = 5_000;
const VOLUME_STEP: i16 = 5;
/// Narrower than this, the Now Playing panel is left out.
const PANEL_MIN_WIDTH: f32 = 1040.0;

fn top_bar(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    ui.horizontal(|ui| {
        if chevron_button(ui, true, view.can_go_back(), "Back") {
            view.go_back(cx.out);
        }
        if chevron_button(ui, false, view.can_go_forward(), "Forward") {
            view.go_forward(cx.out);
        }
        ui.add_space(4.0);
        let home = RichText::new("Home").size(14.0);
        if ui
            .selectable_label(view.route == Route::Home, home)
            .clicked()
        {
            view.go(Route::Home, cx.out);
        }
        ui.add_space(10.0);
        pages::search::search_box(ui, view, cx);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(6.0);
            let settings = RichText::new("Settings").size(13.0);
            if ui
                .selectable_label(view.route == Route::Settings, settings)
                .clicked()
            {
                view.go(Route::Settings, cx.out);
            }
            let state = cx.state;
            if let Some(quality) = &state.playback.audio_quality {
                ui.label(
                    RichText::new(quality.badge().to_uppercase())
                        .size(11.5)
                        .color(DIM),
                );
                ui.add_space(6.0);
            }
            let (text, color) = match (&state.soloist, &state.device) {
                (SoloistStatus::Connected, Some(device)) if !device.logged_in => {
                    (format!("{} · pair soloist once", device.device_name), WARN)
                }
                (SoloistStatus::Connected, Some(device)) if device.is_active => {
                    (device.device_name.clone(), ACCENT)
                }
                (SoloistStatus::Connected, Some(device)) => (device.device_name.clone(), DIM),
                (SoloistStatus::Connecting, _) => ("connecting…".to_string(), DIM),
                (SoloistStatus::Reconnecting { attempt }, _) => {
                    (format!("reconnecting ({attempt})…"), WARN)
                }
                (SoloistStatus::BinaryNotFound, _) => ("soloist not found".to_string(), ERROR),
                (SoloistStatus::BinaryExpired, _) => ("soloist build expired".to_string(), ERROR),
                (SoloistStatus::Failed { .. }, _) => ("soloist failed".to_string(), ERROR),
                _ => ("soloist not connected".to_string(), WARN),
            };
            let device =
                egui::Button::new(RichText::new(text).size(12.5).color(color)).frame(false);
            if ui.add(device).on_hover_text("Devices").clicked() {
                view.go(Route::Devices, cx.out);
            }
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, color);
        });
    });
}

/// The most pressing message, if there is one.
fn status_line(view: &View, cx: &Cx<'_>) -> Option<(String, Color32)> {
    let (state, now_ms) = (cx.state, cx.now_ms);
    if let Some(error) = &state.last_error {
        return Some((error.clone(), ERROR));
    }
    if let Some(notice) = &view.notice {
        return Some((notice.clone(), WARN));
    }
    if let Some(until) = state.library.quota_until_ms.filter(|until| *until > now_ms) {
        return Some((
            format!(
                "Spotify API quota exceeded; search and lists are paused for {}s. Playback is unaffected.",
                (until - now_ms).div_ceil(1000)
            ),
            WARN,
        ));
    }
    match state.auth {
        AuthState::LoggedOut => Some((
            "Not logged in to the Web API — run sp-cli login for search and playlists.".into(),
            WARN,
        )),
        AuthState::NeedsReauth => Some((
            "The Spotify session expired — run sp-cli login again.".into(),
            WARN,
        )),
        _ => None,
    }
}

/// Keys that work anywhere except while typing.
fn shortcuts(ui: &Ui, view: &mut View, out: &mut Vec<AppCommand>) {
    let command = ui.input(|i| i.modifiers.command);
    if command && ui.input(|i| i.key_pressed(Key::F)) {
        view.search.focus = true;
    }
    if command && ui.input(|i| i.key_pressed(Key::OpenBracket)) {
        view.go_back(out);
    }
    if command && ui.input(|i| i.key_pressed(Key::CloseBracket)) {
        view.go_forward(out);
    }
    if ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    ui.input(|input| {
        let pressed = |key: Key| input.key_pressed(key) && !input.modifiers.any();
        for (key, command) in [
            (Key::Space, AppCommand::TogglePlayPause),
            (Key::N, AppCommand::Next),
            (Key::B, AppCommand::Previous),
            (Key::S, AppCommand::ToggleShuffle),
            (Key::R, AppCommand::CycleRepeat),
            (
                Key::ArrowRight,
                AppCommand::SeekRelative {
                    delta_ms: SEEK_STEP_MS,
                },
            ),
            (
                Key::ArrowLeft,
                AppCommand::SeekRelative {
                    delta_ms: -SEEK_STEP_MS,
                },
            ),
            (Key::Plus, AppCommand::AdjustVolume { delta: VOLUME_STEP }),
            (Key::Equals, AppCommand::AdjustVolume { delta: VOLUME_STEP }),
            (
                Key::Minus,
                AppCommand::AdjustVolume {
                    delta: -VOLUME_STEP,
                },
            ),
        ] {
            if pressed(key) {
                out.push(command);
            }
        }
    });
    let plain = |key: Key| ui.input(|i| i.key_pressed(key) && !i.modifiers.any());
    if plain(Key::Slash) {
        view.search.focus = true;
    }
    if plain(Key::Escape) {
        if view.fullscreen {
            view.fullscreen = false;
        } else {
            out.push(AppCommand::ClearError);
        }
    }
    if plain(Key::F) {
        view.fullscreen = !view.fullscreen;
    }
    if plain(Key::M) {
        view.mini = !view.mini;
    }
}

/// Draws the window. The intents the user's input stands for are pushed to
/// `cx.out`.
/// The smallest the full window may be made.
pub const MIN_SIZE: Vec2 = Vec2::new(820.0, 520.0);

/// Resizes the window when the mini player is entered or left.
fn fit_window(ui: &Ui, view: &mut View) {
    use egui::{ViewportCommand, WindowLevel};
    let ctx = ui.ctx();
    match (view.mini, view.before_mini) {
        (true, None) => {
            let now = ctx.input(|i| i.viewport().inner_rect.map(|rect| rect.size()));
            view.before_mini = Some(now.unwrap_or(Vec2::new(1280.0, 800.0)));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(player::MINI_SIZE));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(player::MINI_SIZE));
            // A mini player is for keeping in view over other windows.
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        }
        (false, Some(size)) => {
            view.before_mini = None;
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(MIN_SIZE));
        }
        _ => {}
    }
}

pub fn draw(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    cx.images.poll(ui.ctx());
    shortcuts(ui, view, cx.out);
    fit_window(ui, view);
    if view.mini {
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(PANEL).inner_margin(Margin::same(16)))
            .show(ui, |ui| player::mini(ui, view, cx));
        return;
    }
    let bar =
        |fill: Color32, x: i8, y: i8| Frame::NONE.fill(fill).inner_margin(Margin::symmetric(x, y));
    let wide = ui.available_width() >= PANEL_MIN_WIDTH;

    egui::Panel::top("top")
        .frame(bar(BG, 12, 8))
        .show(ui, |ui| top_bar(ui, view, cx));
    egui::Panel::bottom("player")
        .frame(bar(PANEL, 14, 8))
        .show(ui, |ui| {
            player::show(ui, view, cx);
            if let Some((text, color)) = status_line(view, cx) {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(text).size(12.5).color(color));
                    if cx.state.last_error.is_some() && ui.small_button("Dismiss").clicked() {
                        cx.out.push(AppCommand::ClearError);
                    }
                });
            }
        });
    egui::Panel::left("library")
        .frame(bar(PANEL, 10, 10))
        .default_size(250.0)
        .show(ui, |ui| sidebar::show(ui, view, cx));
    if view.show_now_playing && wide && !view.fullscreen {
        egui::Panel::right("now_playing")
            .frame(bar(PANEL, 14, 12))
            .default_size(300.0)
            .show(ui, |ui| now_playing::panel(ui, view, cx));
    }
    egui::CentralPanel::default()
        .frame(bar(BG, 22, 16))
        .show(ui, |ui| {
            if view.fullscreen {
                return now_playing::fullscreen(ui, view, cx);
            }
            match view.route.clone() {
                Route::Home => pages::home::show(ui, view, cx),
                Route::Collection(_) => {
                    let artist = cx
                        .state
                        .library
                        .collection
                        .ready()
                        .is_some_and(|c| c.kind == EntityKind::Artist);
                    if artist {
                        pages::artist::show(ui, view, cx);
                    } else {
                        pages::collection::show(ui, view, cx);
                    }
                }
                Route::Search => pages::search::show(ui, view, cx),
                Route::Queue => pages::queue::show(ui, view, cx),
                Route::Lyrics => pages::lyrics::show(ui, view, cx),
                Route::Devices => pages::devices::show(ui, view, cx),
                Route::Settings => pages::settings::show(ui, view, cx),
            }
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::testing::{sample, sent, shot, shots_wanted, window};

    type Named = (&'static str, fn() -> Route);
    const ROUTES: [Named; 7] = [
        ("home", || Route::Home),
        ("collection", || {
            Route::Collection("spotify:playlist:0".into())
        }),
        ("search", || Route::Search),
        ("queue", || Route::Queue),
        ("lyrics", || Route::Lyrics),
        ("devices", || Route::Devices),
        ("settings", || Route::Settings),
    ];

    #[test]
    fn every_page_lays_out_with_the_frame_around_it() {
        for (name, route) in ROUTES {
            let window = window(route(), sample(), false);
            // The sidebar and the player are on every page.
            assert!(window.query_by_label("Late Shift").is_some(), "{name}");
            assert!(window.query_by_label("Play / pause").is_some(), "{name}");
        }
    }

    #[test]
    fn the_top_bar_navigates_and_keys_reach_the_player() {
        let mut window = window(Route::Home, sample(), false);
        sent(&mut window);
        window.get_by_label("Queue").click();
        assert!(sent(&mut window).is_empty());
        assert_eq!(window.state().view.route, Route::Queue);
        window.get_by_label("Back").click();
        assert_eq!(sent(&mut window), vec![AppCommand::LoadHome]);
        assert_eq!(window.state().view.route, Route::Home);
        window.get_by_label("Forward").click();
        sent(&mut window);
        assert_eq!(window.state().view.route, Route::Queue);

        window.key_press(Key::Space);
        assert_eq!(sent(&mut window), vec![AppCommand::TogglePlayPause]);
        window.key_press(Key::ArrowRight);
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::SeekRelative { delta_ms: 5_000 }]
        );
        window.key_press(Key::F);
        sent(&mut window);
        assert!(window.state().view.fullscreen);
        window.key_press(Key::Escape);
        assert!(sent(&mut window).is_empty());
        assert!(!window.state().view.fullscreen);
        // M shrinks the window to the mini player and back.
        window.key_press(Key::M);
        sent(&mut window);
        assert!(window.state().view.mini);
        assert!(window.query_by_label("Late Shift").is_none());
        assert!(window.state().view.before_mini.is_some());
        window.key_press(Key::M);
        sent(&mut window);
        assert!(!window.state().view.mini && window.state().view.before_mini.is_none());
        assert!(window.query_by_label("Late Shift").is_some());
    }

    /// Writes every page to `target/sp-gui-shots/`. It compares nothing.
    #[test]
    fn screenshots() {
        if !shots_wanted() {
            return;
        }
        for (name, route) in ROUTES {
            shot(
                &mut window(route(), sample(), true),
                &format!("window_{name}"),
            );
        }
    }
}
