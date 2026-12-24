//! Settings kept in the configuration file, and what the application knows
//! about its session and its files.

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, ScrollArea, Ui};
use sp_core::{AppCommand, AuthState, Config, Load, SoloistStatus};

use crate::nav::{Cx, View};
use crate::theme::*;

const WIDTH: f32 = 720.0;
/// Days left at which the Soloist build expiry is shown as a warning.
const EXPIRY_WARNING_DAYS: u32 = 14;

const SHORTCUTS: [(&str, &str); 11] = [
    ("Space", "Play or pause"),
    ("N / B", "Next / previous track"),
    ("Left / Right", "Seek 5 seconds"),
    ("+ / -", "Volume"),
    ("S", "Shuffle"),
    ("R", "Repeat"),
    ("/ or Cmd-F", "Search"),
    ("F", "Full-window now playing"),
    ("M", "Mini player"),
    ("Cmd-[ / Cmd-]", "Back / forward"),
    ("Esc", "Dismiss an error, or leave the full-window view"),
];

/// What the page remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// The device name as it is being edited; `None` until first shown.
    device_name: Option<String>,
    /// Why the last edit of the device name was refused.
    device_name_error: Option<&'static str>,
}

/// A titled card.
fn group(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(PANEL)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(WIDTH.min(ui.available_width()));
            ui.label(RichText::new(title).size(15.0).strong());
            ui.add_space(8.0);
            content(ui);
        });
    ui.add_space(12.0);
}

/// A setting: its name and explanation on the left, its control on the right.
fn setting(ui: &mut Ui, name: &str, about: &str, control: impl FnOnce(&mut Ui, egui::Id)) {
    ui.horizontal(|ui| {
        let label = ui
            .vertical(|ui| {
                ui.set_width((ui.available_width() - 250.0).max(200.0));
                // The control is named after this label for screen readers.
                let label = ui.label(RichText::new(name).size(13.5)).id;
                ui.add(egui::Label::new(RichText::new(about).size(12.0).color(DIM)).wrap());
                label
            })
            .inner;
        control(ui, label);
    });
    ui.add_space(10.0);
}

fn fact(ui: &mut Ui, name: &str, value: &str, color: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(13.0).color(SOFT));
        ui.add(egui::Label::new(RichText::new(value).size(13.0).color(color)).selectable(true));
    });
}

/// Takes an edited device name into the configuration. Says whether the
/// configuration changed, or why the name was refused.
fn accept_device_name(text: &str, config: &mut Config) -> Result<bool, &'static str> {
    let name = text.trim();
    if name.is_empty() {
        return Err("A device needs a name.");
    }
    if name == config.device_name {
        return Ok(false);
    }
    config.device_name = name.to_string();
    Ok(true)
}

fn capitalised(word: &str) -> String {
    let mut letters = word.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn count<T>(load: &Load<Vec<T>>) -> String {
    load.ready()
        .map_or_else(|| "—".to_string(), |items| items.len().to_string())
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let state = cx.state;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.label(RichText::new("Settings").size(28.0).strong());
            ui.add_space(12.0);

            group(ui, "Playback", |ui| {
                setting(
                    ui,
                    "Volume normalization",
                    "Evens out loudness between tracks. Applies the next time the playback engine starts.",
                    |ui, label| {
                        let current = cx.config.normalization.clone();
                        let shown = current
                            .as_deref()
                            .map_or_else(|| "Soloist default".to_string(), capitalised);
                        egui::ComboBox::from_id_salt("normalization")
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                let mut choice = current.clone();
                                ui.selectable_value(&mut choice, None, "Soloist default");
                                for mode in Config::NORMALIZATION_MODES {
                                    ui.selectable_value(
                                        &mut choice,
                                        Some(mode.to_string()),
                                        capitalised(mode),
                                    );
                                }
                                if choice != current {
                                    cx.config.normalization = choice;
                                    *cx.save_config = true;
                                }
                            })
                            .response
                            .labelled_by(label);
                    },
                );
                setting(
                    ui,
                    "Device name",
                    "What this computer is called in Spotify Connect. Applies the next time the playback engine starts.",
                    |ui, label| {
                        let text = view
                            .settings
                            .device_name
                            .get_or_insert_with(|| cx.config.device_name.clone());
                        let response = ui
                            .add(egui::TextEdit::singleline(text).desired_width(200.0))
                            .labelled_by(label);
                        // Enter also takes the focus away, so this covers both.
                        if response.lost_focus() {
                            match accept_device_name(text, cx.config) {
                                Ok(changed) => {
                                    view.settings.device_name_error = None;
                                    *cx.save_config |= changed;
                                }
                                Err(why) => view.settings.device_name_error = Some(why),
                            }
                        }
                    },
                );
                if let Some(error) = view.settings.device_name_error {
                    ui.label(RichText::new(error).size(12.5).color(ERROR));
                }
            });

            group(ui, "Account", |ui| {
                let (session, color) = match &state.auth {
                    AuthState::Unknown => ("Not checked yet".to_string(), SOFT),
                    AuthState::LoggedOut => ("Not logged in".to_string(), WARN),
                    AuthState::NeedsReauth => ("Session expired".to_string(), WARN),
                    AuthState::LoggedIn {
                        refresh_expires_in_days: Some(days),
                    } => (format!("Logged in · the login expires in {days} days"), WARN),
                    AuthState::LoggedIn { .. } => ("Logged in".to_string(), FG),
                };
                fact(ui, "Web API session:", &session, color);
                ui.label(
                    RichText::new("Log in or out from a terminal with sp-cli login and sp-cli logout.")
                        .size(12.0)
                        .color(DIM),
                );
                ui.add_space(8.0);
                let engine = match &state.soloist {
                    SoloistStatus::Disconnected => "Not connected".to_string(),
                    SoloistStatus::Connecting => "Connecting".to_string(),
                    SoloistStatus::Connected => "Connected".to_string(),
                    SoloistStatus::Reconnecting { attempt } => format!("Reconnecting (attempt {attempt})"),
                    SoloistStatus::BinaryNotFound => "The soloist program was not found".to_string(),
                    SoloistStatus::BinaryExpired => "The soloist build has expired".to_string(),
                    SoloistStatus::Failed { reason } => format!("Failed: {reason}"),
                };
                let fine = state.soloist == SoloistStatus::Connected;
                fact(ui, "Playback engine:", &engine, if fine { FG } else { WARN });
                if let Some(device) = &state.device {
                    let about = format!(
                        "{} · {} · {}",
                        device.device_name,
                        if device.logged_in { "logged in" } else { "not logged in" },
                        if device.is_active { "active" } else { "not the active device" },
                    );
                    fact(ui, "Connect device:", &about, FG);
                }
                if let Some(days) = state.soloist_expires_in_days(cx.now_ms) {
                    let color = if days <= EXPIRY_WARNING_DAYS { WARN } else { FG };
                    fact(ui, "Engine build:", &format!("expires in {days} days"), color);
                }
            });

            group(ui, "Library", |ui| {
                let library = &state.library;
                fact(ui, "Playlists:", &count(&library.playlists), FG);
                fact(ui, "Saved albums:", &count(&library.albums), FG);
                fact(ui, "Followed artists:", &count(&library.artists), FG);
                ui.add_space(6.0);
                if ui.button("Reload library").clicked() {
                    cx.out.push(AppCommand::LoadLibrary);
                    cx.out.push(AppCommand::LoadHome);
                }
            });

            group(ui, "Keyboard shortcuts", |ui| {
                egui::Grid::new("shortcuts")
                    .num_columns(2)
                    .spacing([28.0, 6.0])
                    .show(ui, |ui| {
                        for (keys, what) in SHORTCUTS {
                            ui.label(RichText::new(keys).size(13.0).color(ACCENT));
                            ui.label(RichText::new(what).size(13.0));
                            ui.end_row();
                        }
                    });
            });

            group(ui, "About", |ui| {
                fact(ui, "Version:", env!("CARGO_PKG_VERSION"), FG);
                let path = |found: Result<std::path::PathBuf, sp_core::CoreError>| {
                    found.map_or_else(|_| "unavailable".to_string(), |p| p.display().to_string())
                };
                fact(ui, "Settings file:", &path(sp_core::config::config_file()), SOFT);
                fact(ui, "Log file:", &path(sp_core::config::log_file()), SOFT);
                fact(ui, "Cache:", &path(sp_core::config::cache_file()), SOFT);
            });
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::nav::Route;
    use crate::testing::{sample, sent, shot, shots_wanted, window};

    #[test]
    fn the_page_shows_the_session_and_reloads_the_library() {
        let mut window = window(Route::Settings, sample(), false);
        sent(&mut window);
        assert!(window.query_by_label("Connected").is_some());
        assert!(
            window
                .query_by_label("spotify-rust · logged in · active")
                .is_some()
        );
        window.get_by_label("Reload library").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::LoadLibrary, AppCommand::LoadHome]
        );
        assert!(!window.state().save_config);
    }

    #[test]
    fn an_empty_device_name_is_refused_and_a_new_one_is_saved() {
        let mut config = Config::default();
        assert_eq!(
            accept_device_name("   ", &mut config),
            Err("A device needs a name.")
        );
        assert_eq!(config.device_name, "spotify-rust");
        assert_eq!(accept_device_name(" spotify-rust ", &mut config), Ok(false));
        assert_eq!(accept_device_name(" Desk ", &mut config), Ok(true));
        assert_eq!(config.device_name, "Desk");
    }

    #[test]
    fn words_are_capitalised_and_counts_wait_for_their_list() {
        assert_eq!(capitalised("loud"), "Loud");
        assert_eq!(capitalised(""), "");
        assert_eq!(count(&Load::Ready(vec![1, 2, 3])), "3");
        assert_eq!(count::<u8>(&Load::Loading), "—");
    }

    #[test]
    fn settings_shot() {
        if shots_wanted() {
            shot(&mut window(Route::Settings, sample(), true), "settings");
        }
    }
}
