//! An artist: their albums as a grid.

// The stand-in shares one import list with the other parts of the window.
#![allow(unused_imports)]

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, PlaybackStatus, RepeatMode};

use crate::nav::{Cx, Route, View};
use crate::theme::*;

/// Draws the open collection when it is an artist. A stand-in that lists
/// the albums through the ordinary collection page.
pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    crate::pages::collection::show(ui, view, cx);
}
