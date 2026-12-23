//! Lyrics of the playing track.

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
    /// The line last scrolled to.
    pub line: Option<usize>,
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let (state, out, now_ms) = (cx.state, &mut *cx.out, cx.now_ms);

    let lyrics = state.library.lyrics.ready();
    let meta = match lyrics {
        Some(lyrics) if lyrics.is_synced() => "follows the music · click a line to jump there",
        Some(lyrics) if !lyrics.lines.is_empty() => "not timed for this track",
        _ => "from lrclib.net",
    };
    header(ui, "Lyrics", meta);
    ui.add_space(8.0);
    if state.playback.track.is_none() {
        note(ui, "Nothing is playing.", DIM);
        return;
    }
    if load_note(ui, &state.library.lyrics, "Loading…") {
        return;
    }
    let Some(lyrics) = lyrics else {
        return;
    };
    if lyrics.lines.is_empty() {
        let text = if lyrics.instrumental {
            "This track is instrumental."
        } else {
            "No lyrics were found for this track."
        };
        note(ui, text, DIM);
        return;
    }
    let current = lyrics.current_line(state.progress_ms(now_ms));
    // Scroll once when the line changes; doing it every frame would keep
    // the window repainting and fight the user's own scrolling.
    let follow = current.filter(|line| view.lyrics.line != Some(*line));
    view.lyrics.line = current;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for (index, line) in lyrics.lines.iter().enumerate() {
                let (color, size) = match current {
                    Some(now) if index == now => (ACCENT, 20.0),
                    Some(now) if index < now => (DIM, 17.0),
                    _ if lyrics.is_synced() => (SOFT, 17.0),
                    _ => (FG, 17.0),
                };
                let text = if line.text.is_empty() {
                    "· · ·"
                } else {
                    &line.text
                };
                let label = egui::Label::new(RichText::new(text).size(size).color(color))
                    .sense(Sense::click());
                let response = ui.add(label);
                if follow == Some(index) {
                    response.scroll_to_me(Some(Align::Center));
                }
                if let (true, Some(position_ms)) = (response.clicked(), line.time_ms) {
                    out.push(AppCommand::Seek { position_ms });
                }
            }
        });
}
