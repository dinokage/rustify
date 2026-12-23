//! What plays next.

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
pub struct State {
    pub selected: Option<usize>,
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let (state, out) = (cx.state, &mut *cx.out);

    let upcoming = &state.queue.upcoming;
    header(ui, "Queue", &format!("{} upcoming", upcoming.len()));
    ui.add_space(8.0);
    if upcoming.is_empty() {
        note(ui, "Nothing queued.", DIM);
        return;
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, upcoming.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for index in range {
                let track = &upcoming[index].track;
                let artists = track.artist_line();
                let text = RowText {
                    marker: Marker::Text((index + 1).to_string()),
                    title: track.display_name(),
                    sub: &artists,
                    album: track
                        .album
                        .as_ref()
                        .and_then(|a| a.name.as_deref())
                        .unwrap_or_default(),
                    time: track.duration_ms.map(clock).unwrap_or_default(),
                    lit: false,
                };
                let response = row(ui, &text, view.queue.selected == Some(index));
                if response.clicked() {
                    view.queue.selected = Some(index);
                }
                if response.double_clicked() {
                    out.push(AppCommand::Play {
                        uri: track.uri.clone(),
                    });
                }
            }
        });
}
