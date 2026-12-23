//! Search: the box in the top bar and the results page.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// What the search remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// The text in the box.
    pub text: String,
    /// Put the keyboard focus in the box on the next frame.
    pub focus: bool,
    pub selected: Option<usize>,
}

/// The search box of the top bar. Enter sends the query and shows the
/// results page.
pub fn search_box(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let field = egui::TextEdit::singleline(&mut view.search.text)
        .hint_text("Search tracks, albums, artists, playlists, podcasts")
        .desired_width(360.0)
        .margin(Margin::symmetric(10, 5));
    let response = ui.add(field);
    if std::mem::take(&mut view.search.focus) {
        response.request_focus();
    }
    let entered = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    if entered && !view.search.text.trim().is_empty() {
        cx.out.push(AppCommand::Search {
            query: view.search.text.clone(),
        });
        view.search.selected = None;
        view.go(Route::Search, cx.out);
    }
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let (state, out) = (cx.state, &mut *cx.out);
    header(ui, "Search", &state.library.search_query);
    ui.add_space(8.0);
    if load_note(
        ui,
        &state.library.search,
        "Type in the box above and press Enter.",
    ) {
        return;
    }
    let Some(results) = state.library.search.ready() else {
        return;
    };
    if results.is_empty() {
        note(ui, "Nothing found.", DIM);
        return;
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut index = 0;
            for (title, items) in [
                ("TRACKS", &results.tracks),
                ("ALBUMS", &results.albums),
                ("ARTISTS", &results.artists),
                ("PLAYLISTS", &results.playlists),
                ("PODCASTS", &results.shows),
                ("EPISODES", &results.episodes),
                ("AUDIOBOOKS", &results.audiobooks),
            ] {
                if items.is_empty() {
                    continue;
                }
                ui.add_space(10.0);
                section_heading(ui, title);
                ui.add_space(4.0);
                for item in items {
                    let is_selected = view.search.selected == Some(index);
                    let response = row(ui, &media_row(index, item, false, state), is_selected);
                    if response.clicked() {
                        view.search.selected = Some(index);
                    }
                    if response.double_clicked() {
                        if is_container(item.kind) {
                            view.open(&item.uri, out);
                        } else {
                            out.push(AppCommand::Play {
                                uri: item.uri.clone(),
                            });
                        }
                    }
                    index += 1;
                }
            }
        });
}
