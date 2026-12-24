//! The library on the left: liked songs, then playlists, albums and artists,
//! with filters, sorting and playlist management.

use eframe::egui::{
    self, Align, Align2, CornerRadius, Key, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
    Vec2, pos2, vec2,
};
use sp_core::{AppCommand, EntityKind, LIKED_SONGS_URI, Load, MediaItem};

use crate::nav::{Cx, View};
use crate::theme::*;

const ROW: f32 = 52.0;

/// What the sidebar remembers between frames.
#[derive(Debug, Default)]
pub struct State {
    /// The one kind shown, when a chip is on.
    pub kind: Option<EntityKind>,
    /// Text the names are narrowed to.
    pub filter: String,
    /// Sorted by name instead of the order the library gives.
    pub by_name: bool,
    /// Name being typed for a playlist to create.
    creating: Option<String>,
    /// Playlist being renamed, and the name being typed.
    renaming: Option<(String, String)>,
    /// Playlist whose deletion was asked for once.
    deleting: Option<String>,
}

/// A painted "+".
fn plus_button(ui: &mut Ui, name: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if response.hovered() {
        ui.painter().circle_filled(rect.center(), 13.0, HOVER);
    }
    let (c, s) = (rect.center(), 5.5);
    let stroke = Stroke::new(1.7, if response.hovered() { FG } else { SOFT });
    ui.painter()
        .line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke);
    ui.painter()
        .line_segment([pos2(c.x, c.y - s), pos2(c.x, c.y + s)], stroke);
    response.on_hover_text(name).clicked()
}

/// A rounded chip that is lit while its filter is on.
fn chip(ui: &mut Ui, text: &str, on: bool) -> bool {
    let (fill, color) = if on { (FG, BG) } else { (RAISED, FG) };
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).color(color))
            .fill(fill)
            .corner_radius(CornerRadius::same(12)),
    )
    .clicked()
}

/// A one-line text field that reports Enter and Escape.
fn inline_field(ui: &mut Ui, text: &mut String, hint: &str) -> (bool, bool) {
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
    if !response.has_focus() && !response.lost_focus() {
        response.request_focus();
    }
    let entered = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let cancelled = ui.input(|i| i.key_pressed(Key::Escape));
    (entered, cancelled)
}

fn kind_word(kind: EntityKind) -> &'static str {
    match kind {
        EntityKind::Album => "Album",
        EntityKind::Artist => "Artist",
        _ => "Playlist",
    }
}

/// One row: picture, name, and what it is.
fn item_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    item: &MediaItem,
    is_open: bool,
    is_playing: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &item.name));
    if is_open || response.hovered() {
        let fill = if is_open { RAISED } else { HOVER };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    }
    let art = Rect::from_min_size(rect.min + vec2(6.0, 6.0), Vec2::splat(ROW - 12.0));
    let texture = item
        .image
        .as_deref()
        .and_then(|url| cx.images.get(ui.ctx(), url));
    let radius = if item.kind == EntityKind::Artist {
        20
    } else {
        4
    };
    picture(ui, art, texture.as_ref(), radius);
    let text = Rect::from_min_max(
        pos2(art.right() + 10.0, rect.top() + 9.0),
        pos2(rect.right() - 8.0, rect.bottom() - 9.0),
    );
    let name = if is_playing { ACCENT } else { FG };
    text_in(ui, text, Align2::LEFT_TOP, &item.name, 13.5, name);
    let about = if item.detail.is_empty() || item.kind == EntityKind::Artist {
        kind_word(item.kind).to_string()
    } else {
        format!("{} · {}", kind_word(item.kind), item.detail)
    };
    text_in(ui, text, Align2::LEFT_BOTTOM, &about, 12.0, DIM);
    response
}

/// The right-click menu of a row.
fn item_menu(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>, item: &MediaItem) {
    if ui.button("Play").clicked() {
        cx.out.push(AppCommand::Play {
            uri: item.uri.clone(),
        });
        ui.close();
    }
    if ui.button("Open").clicked() {
        view.open(&item.uri, cx.out);
        ui.close();
    }
    if item.kind != EntityKind::Playlist {
        if ui.button("Remove from library").clicked() {
            cx.out.push(AppCommand::SetSaved {
                uri: item.uri.clone(),
                saved: false,
            });
            ui.close();
        }
        return;
    }
    if ui.button("Rename").clicked() {
        view.sidebar.renaming = Some((item.uri.clone(), item.name.clone()));
        ui.close();
    }
    // Deleting asks first: the entry changes, and only a second click acts.
    if view.sidebar.deleting.as_deref() == Some(item.uri.as_str()) {
        if ui
            .button(RichText::new("Really delete?").color(ERROR))
            .clicked()
        {
            cx.out.push(AppCommand::DeletePlaylist {
                uri: item.uri.clone(),
            });
            view.sidebar.deleting = None;
            ui.close();
        }
    } else if ui.button("Delete").clicked() {
        view.sidebar.deleting = Some(item.uri.clone());
    }
}

pub fn show(ui: &mut Ui, view: &mut View, cx: &mut Cx<'_>) {
    let library = &cx.state.library;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Your Library").size(15.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if plus_button(ui, "Create playlist") {
                view.sidebar.creating = Some(String::new());
            }
        });
    });
    if let Some(name) = &mut view.sidebar.creating {
        let (entered, cancelled) = inline_field(ui, name, "Playlist name");
        if entered && !name.trim().is_empty() {
            cx.out
                .push(AppCommand::CreatePlaylist { name: name.clone() });
        }
        if entered || cancelled {
            view.sidebar.creating = None;
        }
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (label, kind) in [
            ("Playlists", EntityKind::Playlist),
            ("Albums", EntityKind::Album),
            ("Artists", EntityKind::Artist),
        ] {
            let on = view.sidebar.kind == Some(kind);
            if chip(ui, label, on) {
                view.sidebar.kind = (!on).then_some(kind);
            }
        }
    });
    ui.horizontal(|ui| {
        let sort = if view.sidebar.by_name {
            "A–Z"
        } else {
            "Recents"
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(egui::Button::new(RichText::new(sort).size(12.0).color(SOFT)).frame(false))
                .on_hover_text("Change the order")
                .clicked()
            {
                view.sidebar.by_name = !view.sidebar.by_name;
            }
            ui.add(
                egui::TextEdit::singleline(&mut view.sidebar.filter)
                    .hint_text("Filter")
                    .desired_width(f32::INFINITY),
            );
        });
    });
    ui.add_space(4.0);

    // What passes the chips and the filter text, in the chosen order.
    let needle = view.sidebar.filter.trim().to_lowercase();
    let lists = [&library.playlists, &library.albums, &library.artists];
    let mut items: Vec<&MediaItem> = lists
        .iter()
        .filter_map(|list| list.ready())
        .flatten()
        .filter(|item| view.sidebar.kind.is_none_or(|kind| item.kind == kind))
        .filter(|item| needle.is_empty() || item.name.to_lowercase().contains(&needle))
        .collect();
    if view.sidebar.by_name {
        items.sort_by_key(|item| item.name.to_lowercase());
    }
    let open = library.collection.ready().map(|c| c.uri.as_str());
    let playing = cx.state.playback.context_uri.as_deref();
    let liked_shown = view.sidebar.kind.is_none() && "liked songs".contains(&needle);

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            if liked_shown {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, "Liked Songs")
                });
                let is_open = open == Some(LIKED_SONGS_URI);
                if is_open || response.hovered() {
                    let fill = if is_open { RAISED } else { HOVER };
                    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                }
                let art = Rect::from_min_size(rect.min + vec2(6.0, 6.0), Vec2::splat(ROW - 12.0));
                ui.painter().rect_filled(art, CornerRadius::same(4), ACCENT);
                // A small filled heart on the tile.
                let c = art.center();
                for side in [-1.0, 1.0] {
                    ui.painter()
                        .circle_filled(pos2(c.x + side * 4.2, c.y - 2.5), 4.6, BG);
                }
                ui.painter().add(egui::Shape::convex_polygon(
                    vec![
                        pos2(c.x - 8.4, c.y - 0.6),
                        pos2(c.x + 8.4, c.y - 0.6),
                        pos2(c.x, c.y + 8.5),
                    ],
                    BG,
                    Stroke::NONE,
                ));
                let text = Rect::from_min_max(
                    pos2(art.right() + 10.0, rect.top() + 9.0),
                    pos2(rect.right() - 8.0, rect.bottom() - 9.0),
                );
                text_in(ui, text, Align2::LEFT_TOP, "Liked Songs", 13.5, FG);
                text_in(ui, text, Align2::LEFT_BOTTOM, "Playlist", 12.0, DIM);
                if response.clicked() {
                    view.open_liked(cx.out);
                }
            }
            for item in &items {
                if let Some((uri, name)) = &mut view.sidebar.renaming
                    && *uri == item.uri
                {
                    let (entered, cancelled) = inline_field(ui, name, "Playlist name");
                    if entered && !name.trim().is_empty() {
                        cx.out.push(AppCommand::RenamePlaylist {
                            uri: uri.clone(),
                            name: name.clone(),
                        });
                    }
                    if entered || cancelled {
                        view.sidebar.renaming = None;
                    }
                    continue;
                }
                let response = item_row(
                    ui,
                    cx,
                    item,
                    open == Some(item.uri.as_str()),
                    playing == Some(item.uri.as_str()),
                );
                if response.clicked() {
                    view.open(&item.uri, cx.out);
                }
                response.context_menu(|ui| item_menu(ui, view, cx, item));
            }
            // Say why something is missing instead of showing nothing.
            for (what, list) in ["playlists", "albums", "artists"].iter().zip(lists) {
                match list {
                    Load::Loading => note(ui, &format!("Loading your {what}…"), DIM),
                    Load::Failed(reason) => {
                        note(ui, reason, ERROR);
                        break;
                    }
                    _ => {}
                }
            }
            if items.is_empty() && !liked_shown {
                note(ui, "Nothing matches.", DIM);
            }
        });
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::testing::{item, part, sample, sent, shot, shots_wanted};

    fn side(view: View, state: sp_core::AppState, render: bool) -> crate::testing::Window {
        part(view, state, render, (300.0, 760.0), show)
    }

    #[test]
    fn rows_open_and_the_chips_filter_and_sort_narrow_the_list() {
        let mut window = side(View::default(), sample(), false);
        assert!(sent(&mut window).is_empty());
        window.get_by_label("Monsoon Tapes").click();
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::OpenCollection {
                uri: "spotify:playlist:2".into()
            }]
        );
        window.get_by_label("Liked Songs").click();
        assert_eq!(sent(&mut window), vec![AppCommand::OpenLikedSongs]);

        // The Albums chip leaves the one album; clicking it again brings all back.
        window.get_by_label("Albums").click();
        sent(&mut window);
        assert!(window.query_by_label("Low Tide Signals").is_some());
        assert!(window.query_by_label("Late Shift").is_none());
        assert!(window.query_by_label("Liked Songs").is_none());
        window.get_by_label("Albums").click();
        sent(&mut window);
        assert!(window.query_by_label("Late Shift").is_some());

        window.state_mut().view.sidebar.filter = "SHIFT".into();
        window.run_steps(3);
        assert!(window.query_by_label("Late Shift").is_some());
        assert!(window.query_by_label("Night Drive").is_none());
        window.state_mut().view.sidebar.filter = "zzz".into();
        window.run_steps(3);
        assert!(window.query_by_label("Nothing matches.").is_some());
    }

    #[test]
    fn a_playlist_is_created_from_the_plus_button() {
        let mut window = side(View::default(), sample(), false);
        window.get_by_label("Create playlist").click();
        sent(&mut window);
        window.state_mut().view.sidebar.creating = Some("Road trip".into());
        window.run_steps(2);
        window.key_press(Key::Enter);
        assert_eq!(
            sent(&mut window),
            vec![AppCommand::CreatePlaylist {
                name: "Road trip".into()
            }]
        );
        assert!(window.state().view.sidebar.creating.is_none());
    }

    #[test]
    fn loading_and_failure_are_said() {
        let mut state = sample();
        state.library.playlists = Load::Loading;
        state.library.albums = Load::Failed("no connection".into());
        let window = side(View::default(), state, false);
        assert!(window.query_by_label("Loading your playlists…").is_some());
        assert!(window.query_by_label("no connection").is_some());
    }

    #[test]
    fn sidebar_shot() {
        if !shots_wanted() {
            return;
        }
        let mut state = sample();
        if let Load::Ready(playlists) = &mut state.library.playlists {
            playlists.extend(
                (10..40).map(|n| item(EntityKind::Playlist, n, &format!("Another list {n}"), "me")),
            );
        }
        shot(&mut side(View::default(), state, true), "sidebar");
    }
}
