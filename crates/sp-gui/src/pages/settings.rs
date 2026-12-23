//! Settings that are kept in the configuration file.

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
pub struct State {}

pub fn show(ui: &mut Ui, _view: &mut View, cx: &mut Cx<'_>) {
    header(ui, "Settings", "");
    ui.add_space(8.0);
    ui.label(RichText::new(format!("Device name: {}", cx.config.device_name)).color(SOFT));
}
