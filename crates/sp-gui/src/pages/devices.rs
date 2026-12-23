//! The account's Connect devices.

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

    ui.horizontal(|ui| {
        header(ui, "Devices", "double-click one to move playback there");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Refresh").clicked() {
                out.push(AppCommand::LoadDevices);
            }
        });
    });
    ui.add_space(8.0);
    if load_note(ui, &state.library.devices, "No devices loaded.") {
        return;
    }
    let Some(devices) = state.library.devices.ready() else {
        return;
    };
    if devices.is_empty() {
        note(ui, "No devices are online.", DIM);
        return;
    }
    for (index, device) in devices.iter().enumerate() {
        let sub = if device.id.is_none() {
            format!("{} · cannot be controlled from here", device.kind)
        } else if device.is_active {
            format!("{} · playing here", device.kind)
        } else {
            device.kind.clone()
        };
        let text = RowText {
            marker: Marker::Dot(device.is_active),
            title: &device.name,
            sub: &sub,
            album: "",
            time: device
                .volume
                .map(|v| format!("vol {v}"))
                .unwrap_or_default(),
            lit: device.is_active,
        };
        let response = row(ui, &text, view.devices.selected == Some(index));
        if response.clicked() {
            view.devices.selected = Some(index);
        }
        if let (true, Some(device_id)) = (response.double_clicked(), &device.id) {
            out.push(AppCommand::TransferPlayback {
                device_id: device_id.clone(),
            });
        }
    }
}
