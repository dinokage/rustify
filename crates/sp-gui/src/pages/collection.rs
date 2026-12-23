//! The open playlist, album, show or liked songs.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// Ask for the next page when this many rows from the end are on screen.
const LOAD_MORE_MARGIN: usize = 8;

/// What the page remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    pub selected: Option<usize>,
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let (state, out) = (cx.state, &mut *cx.out);

    let Some(collection) = state.library.collection.ready() else {
        header(ui, "Nothing open", "");
        load_note(
            ui,
            &state.library.collection,
            "Open a playlist from the left, or an album or artist from a search.",
        );
        return;
    };
    let uris = || collection.items.iter().map(|i| i.uri.clone());
    let play_from = |index: usize, out: &mut Vec<AppCommand>| {
        let mut rest = uris().skip(index);
        if let Some(uri) = rest.next() {
            out.push(AppCommand::PlayThenQueue {
                uri,
                then: rest.collect(),
            });
        }
    };
    header(ui, &collection.name, &collection_meta(collection));
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if primary_button(ui, "Play").clicked() {
            if collection.uri == LIKED_SONGS_URI {
                // The liked songs are not a playable context: start at the top.
                play_from(0, out);
            } else {
                out.push(AppCommand::Play {
                    uri: collection.uri.clone(),
                });
            }
        }
        let shuffle = state.playback.options.shuffle;
        let label = RichText::new("Shuffle").color(if shuffle { ACCENT } else { FG });
        if ui.button(label).clicked() {
            out.push(AppCommand::ToggleShuffle);
        }
        if ui.button("+ Queue all").clicked() {
            out.push(AppCommand::QueueAll {
                uris: uris().collect(),
            });
        }
    });
    ui.add_space(8.0);
    if collection.items.is_empty() {
        note(ui, "Empty.", DIM);
        return;
    }
    let numbered = collection.kind != EntityKind::Artist;
    let total = collection.items.len();
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, total, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if range.end + LOAD_MORE_MARGIN >= total
                && collection.next_offset.is_some()
                && !collection.loading_more
            {
                out.push(AppCommand::LoadMoreCollection);
            }
            for index in range {
                let item = &collection.items[index];
                let is_selected = view.collection.selected == Some(index);
                let response = row(ui, &media_row(index, item, numbered, state), is_selected);
                if response.clicked() {
                    view.collection.selected = Some(index);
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
                response.context_menu(|ui| {
                    if ui.button("Play").clicked() {
                        out.push(AppCommand::Play {
                            uri: item.uri.clone(),
                        });
                        ui.close();
                    }
                    if item.kind == EntityKind::Track {
                        if ui.button("Play from here").clicked() {
                            play_from(index, out);
                            ui.close();
                        }
                        if ui.button("Add to queue").clicked() {
                            out.push(AppCommand::AddToQueue {
                                uri: item.uri.clone(),
                            });
                            ui.close();
                        }
                    }
                });
            }
        });
}
