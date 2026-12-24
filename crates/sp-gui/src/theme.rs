//! Colours, sizes and the small widgets every part of the window shares.
//!
//! Icons are painted as shapes, never taken from a font: the bundled font has
//! few symbols, and a missing glyph is a box on screen (and a panic under the
//! test harness).

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Rect, RichText, Sense, Stroke, TextureHandle, Ui,
    Vec2, pos2, vec2,
};
use sp_core::{AppState, Collection, EntityKind, Load, MediaItem};

pub const BG: Color32 = Color32::from_rgb(11, 12, 14);
pub const PANEL: Color32 = Color32::from_rgb(15, 17, 21);
pub const RAISED: Color32 = Color32::from_rgb(27, 33, 47);
pub const HOVER: Color32 = Color32::from_rgb(20, 24, 33);
pub const FG: Color32 = Color32::from_rgb(231, 233, 237);
pub const SOFT: Color32 = Color32::from_rgb(160, 166, 178);
pub const DIM: Color32 = Color32::from_rgb(111, 119, 133);
pub const RULE: Color32 = Color32::from_rgb(40, 45, 55);
pub const ACCENT: Color32 = Color32::from_rgb(138, 180, 255);
pub const WARN: Color32 = Color32::from_rgb(240, 200, 110);
pub const ERROR: Color32 = Color32::from_rgb(255, 120, 120);

pub const ROW_HEIGHT: f32 = 46.0;

/// `m:ss` (or `h:mm:ss`) from milliseconds.
pub fn clock(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Sets the colours and spacing of the whole application.
pub fn apply_style(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
    ctx.all_styles_mut(|style| {
        let visuals = &mut style.visuals;
        visuals.panel_fill = BG;
        visuals.window_fill = PANEL;
        visuals.extreme_bg_color = PANEL;
        visuals.faint_bg_color = HOVER;
        visuals.override_text_color = Some(FG);
        visuals.selection.bg_fill = RAISED;
        visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        visuals.hyperlink_color = ACCENT;
        visuals.window_stroke = Stroke::new(1.0, RULE);
        for widget in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(6);
            widget.bg_stroke = Stroke::NONE;
        }
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, RULE);
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_fill = RULE;
        visuals.widgets.hovered.weak_bg_fill = HOVER;
        visuals.widgets.hovered.bg_fill = RAISED;
        visuals.widgets.active.weak_bg_fill = RAISED;
        visuals.widgets.active.bg_fill = ACCENT;
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(10.0, 5.0);
    });
}

/// Text in a cell: clipped to `rect`, never wrapped.
pub fn text_in(ui: &Ui, rect: Rect, align: Align2, text: &str, size: f32, color: Color32) {
    let anchor = match align {
        Align2::RIGHT_CENTER => pos2(rect.right(), rect.center().y),
        Align2::LEFT_TOP => rect.left_top(),
        Align2::LEFT_BOTTOM => rect.left_bottom(),
        _ => pos2(rect.left(), rect.center().y),
    };
    ui.painter()
        .with_clip_rect(rect.intersect(ui.clip_rect()))
        .text(anchor, align, text, FontId::proportional(size), color);
}

/// What stands in front of a row.
pub enum Marker {
    Text(String),
    /// The triangle that marks the playing track.
    Playing,
    /// A dot, filled for the active device.
    Dot(bool),
}

/// What a row of a list shows.
pub struct RowText<'a> {
    pub marker: Marker,
    pub title: &'a str,
    pub sub: &'a str,
    pub album: &'a str,
    pub time: String,
    /// Drawn in the accent colour (the playing track, the active device).
    pub lit: bool,
}

/// Draws one list row and reports how it was clicked.
pub fn row(ui: &mut Ui, text: &RowText<'_>, selected: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
    // The row is painted by hand, so it has to name itself for screen readers.
    response.widget_info(|| {
        let name = if text.sub.is_empty() {
            text.title.to_string()
        } else {
            format!("{}, {}", text.title, text.sub)
        };
        egui::WidgetInfo::labeled(egui::Role::Button, true, name)
    });
    if selected || response.hovered() {
        let fill = if selected { RAISED } else { HOVER };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    }
    let title_color = if text.lit { ACCENT } else { FG };
    let inner = rect.shrink2(vec2(12.0, 6.0));
    let marker = Rect::from_min_size(inner.min, vec2(30.0, inner.height()));
    let mark = pos2(marker.right() - 7.0, marker.center().y);
    match &text.marker {
        Marker::Text(number) => text_in(ui, marker, Align2::RIGHT_CENTER, number, 13.0, DIM),
        Marker::Playing => paint_icon(
            ui.painter(),
            Rect::from_center_size(mark, Vec2::splat(11.0)),
            Icon::Play,
            ACCENT,
        ),
        Marker::Dot(true) => {
            ui.painter().circle_filled(mark, 4.5, ACCENT);
        }
        Marker::Dot(false) => {
            ui.painter().circle_stroke(mark, 4.0, Stroke::new(1.2, DIM));
        }
    }
    let time_width = if text.time.is_empty() { 0.0 } else { 56.0 };
    let body_left = marker.right() + 14.0;
    let body_right = inner.right() - time_width;
    let album_width = if text.album.is_empty() || width < 620.0 {
        0.0
    } else {
        (body_right - body_left) * 0.34
    };
    let title = Rect::from_min_max(
        pos2(body_left, inner.top()),
        pos2(body_right - album_width - 12.0, inner.bottom()),
    );
    if text.sub.is_empty() {
        text_in(
            ui,
            title,
            Align2::LEFT_CENTER,
            text.title,
            14.5,
            title_color,
        );
    } else {
        text_in(ui, title, Align2::LEFT_TOP, text.title, 14.5, title_color);
        text_in(ui, title, Align2::LEFT_BOTTOM, text.sub, 12.5, DIM);
    }
    if album_width > 0.0 {
        let album = Rect::from_min_max(
            pos2(body_right - album_width, inner.top()),
            pos2(body_right - 8.0, inner.bottom()),
        );
        text_in(ui, album, Align2::LEFT_CENTER, text.album, 13.0, DIM);
    }
    if time_width > 0.0 {
        let time = Rect::from_min_max(pos2(body_right, inner.top()), inner.max);
        text_in(ui, time, Align2::RIGHT_CENTER, &text.time, 13.0, DIM);
    }
    response
}

pub fn media_row<'a>(
    index: usize,
    item: &'a MediaItem,
    numbered: bool,
    state: &AppState,
) -> RowText<'a> {
    let playing = state
        .playback
        .track
        .as_ref()
        .is_some_and(|t| t.uri == item.uri);
    RowText {
        marker: if playing {
            Marker::Playing
        } else if numbered {
            Marker::Text((index + 1).to_string())
        } else {
            Marker::Text(String::new())
        },
        title: &item.name,
        sub: &item.detail,
        album: item.album.as_deref().unwrap_or_default(),
        time: item.duration_ms.map(clock).unwrap_or_default(),
        lit: playing,
    }
}

/// A message in place of a list.
pub fn note(ui: &mut Ui, text: &str, color: Color32) {
    ui.add_space(8.0);
    ui.label(RichText::new(text).color(color));
}

/// Shows why a list is missing. Returns `true` when there is a reason.
pub fn load_note<T>(ui: &mut Ui, load: &Load<T>, idle: &str) -> bool {
    match load {
        Load::Ready(_) => return false,
        Load::Idle => note(ui, idle, DIM),
        Load::Loading => note(ui, "Loading…", DIM),
        Load::Failed(reason) => note(ui, reason, ERROR),
    }
    true
}

/// Whether an item is something to open (a page of its own) and not
/// something to play.
pub fn is_container(kind: EntityKind) -> bool {
    matches!(
        kind,
        EntityKind::Playlist
            | EntityKind::Album
            | EntityKind::Artist
            | EntityKind::Show
            | EntityKind::Audiobook
    )
}

pub fn header(ui: &mut Ui, title: &str, meta: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(22.0).strong());
        ui.add_space(6.0);
        ui.label(RichText::new(meta).size(13.0).color(DIM));
    });
}

pub fn collection_meta(collection: &Collection) -> String {
    let unit = match collection.kind {
        EntityKind::Artist => "albums",
        EntityKind::Show => "episodes",
        EntityKind::Audiobook => "chapters",
        _ => "tracks",
    };
    let count = match collection.total {
        Some(total) if usize::try_from(total).is_ok_and(|t| t > collection.items.len()) => {
            format!("{} of {total} {unit}", collection.items.len())
        }
        _ => format!("{} {unit}", collection.items.len()),
    };
    if collection.detail.is_empty() {
        count
    } else {
        format!("{count} · {}", collection.detail)
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Previous,
    Next,
}

/// Draws a transport symbol as shapes, so that it does not depend on a font
/// having the glyph.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let (c, h) = (rect.center(), rect.height().min(rect.width()) / 2.0);
    let triangle = |tip: f32, base: f32| {
        egui::Shape::convex_polygon(
            vec![pos2(base, c.y - h), pos2(tip, c.y), pos2(base, c.y + h)],
            color,
            Stroke::NONE,
        )
    };
    let bar = |left: f32, width: f32| {
        Rect::from_min_max(pos2(left, c.y - h), pos2(left + width, c.y + h))
    };
    let thick = (h * 0.38).max(1.5);
    match icon {
        Icon::Play => {
            painter.add(triangle(c.x + h, c.x - h * 0.75));
        }
        Icon::Pause => {
            painter.rect_filled(bar(c.x - h * 0.75, h * 0.55), CornerRadius::same(1), color);
            painter.rect_filled(bar(c.x + h * 0.2, h * 0.55), CornerRadius::same(1), color);
        }
        Icon::Next => {
            painter.add(triangle(c.x + h * 0.55, c.x - h));
            painter.rect_filled(bar(c.x + h - thick, thick), CornerRadius::ZERO, color);
        }
        Icon::Previous => {
            painter.add(triangle(c.x - h * 0.55, c.x + h));
            painter.rect_filled(bar(c.x - h, thick), CornerRadius::ZERO, color);
        }
    }
}

/// A round button showing a transport symbol; ~fill~ makes it the primary one.
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    diameter: f32,
    fill: Option<Color32>,
    hint: &str,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    let response = response.on_hover_text(hint);
    let hovered = response.hovered();
    match fill {
        Some(fill) => {
            let fill = if hovered {
                fill.gamma_multiply(0.85)
            } else {
                fill
            };
            ui.painter()
                .circle_filled(rect.center(), diameter / 2.0, fill);
        }
        None if hovered => {
            ui.painter()
                .circle_filled(rect.center(), diameter / 2.0, HOVER);
        }
        None => {}
    }
    let color = if fill.is_some() { BG } else { FG };
    paint_icon(ui.painter(), rect.shrink(diameter * 0.32), icon, color);
    response.clicked()
}

/// A transport symbol drawn dim, for a control that can do less than usual
/// right now. `name` is what it is called; `hint` says what it will do.
pub fn dim_icon_button(ui: &mut Ui, icon: Icon, diameter: f32, name: &str, hint: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), diameter / 2.0, HOVER);
    }
    paint_icon(ui.painter(), rect.shrink(diameter * 0.32), icon, DIM);
    response.on_hover_text(hint).clicked()
}

/// A small dim heading above a group, in capitals.
pub fn section_heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.0).color(DIM));
}

/// Paints a heart: filled when the item is in the library.
fn paint_heart(painter: &egui::Painter, rect: Rect, filled: bool, color: Color32) {
    let (c, r) = (rect.center(), rect.width().min(rect.height()) / 2.0);
    // Two lobes and a point, as one outline.
    let mut points = Vec::with_capacity(40);
    for step in 0..=36 {
        let t = std::f32::consts::TAU * step as f32 / 36.0;
        let x = 16.0 * t.sin().powi(3);
        let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos() - (4.0 * t).cos();
        points.push(pos2(c.x + x * r / 17.0, c.y - y * r / 17.0));
    }
    if filled {
        // The outline is not convex, and thin fans of it draw spikes, so the
        // inside is two discs and a triangle, each of them convex.
        let lobe = r * 0.5;
        for side in [-1.0, 1.0] {
            painter.circle_filled(pos2(c.x + side * r * 0.47, c.y - r * 0.3), lobe, color);
        }
        painter.add(egui::Shape::convex_polygon(
            vec![
                pos2(c.x - r * 0.93, c.y - r * 0.08),
                pos2(c.x + r * 0.93, c.y - r * 0.08),
                pos2(c.x, c.y + r * 0.95),
            ],
            color,
            Stroke::NONE,
        ));
    }
    painter.add(egui::Shape::closed_line(points, Stroke::new(1.4, color)));
}

/// A heart toggle. `saved` is `None` while it is not known whether the item
/// is in the library; the heart is then drawn empty and dim. `what` names
/// the item for screen readers. Returns `true` when it was clicked.
pub fn heart_button(ui: &mut Ui, saved: Option<bool>, size: f32, what: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let is_saved = saved == Some(true);
    let name = if is_saved {
        format!("Remove {what} from your library")
    } else {
        format!("Save {what} to your library")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    let color = if is_saved {
        ACCENT
    } else if response.hovered() {
        FG
    } else {
        DIM
    };
    paint_heart(ui.painter(), rect.shrink(size * 0.22), is_saved, color);
    response.on_hover_text(name).clicked()
}

/// Paints an image into `rect`, or a plain tile while it has not loaded.
pub fn picture(ui: &Ui, rect: Rect, texture: Option<&TextureHandle>, radius: u8) {
    match texture {
        Some(texture) => {
            egui::Image::new(texture)
                .corner_radius(CornerRadius::same(radius))
                .paint_at(ui, rect);
        }
        None => {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(radius), RAISED);
        }
    }
}

/// A card for a grid: a square picture with a name and a line of detail
/// under it. `round` draws the picture as a circle, as for an artist.
/// The response covers the whole card.
pub fn card(
    ui: &mut Ui,
    item: &MediaItem,
    texture: Option<&TextureHandle>,
    width: f32,
    round: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, width + 44.0), Sense::click());
    response.widget_info(|| {
        let name = if item.detail.is_empty() {
            item.name.clone()
        } else {
            format!("{}, {}", item.name, item.detail)
        };
        egui::WidgetInfo::labeled(egui::Role::Button, true, name)
    });
    if response.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(8), HOVER);
    }
    let art = Rect::from_min_size(rect.min + vec2(8.0, 8.0), Vec2::splat(width - 16.0));
    let radius = if round {
        ((width - 16.0) / 2.0).min(255.0) as u8
    } else {
        6
    };
    picture(ui, art, texture, radius);
    let text = Rect::from_min_max(
        pos2(art.left(), art.bottom() + 8.0),
        pos2(art.right(), rect.bottom() - 6.0),
    );
    text_in(ui, text, Align2::LEFT_TOP, &item.name, 13.5, FG);
    text_in(ui, text, Align2::LEFT_BOTTOM, &item.detail, 12.0, DIM);
    response
}

/// A back or forward arrow for the top bar, dim and inert when disabled.
pub fn chevron_button(ui: &mut Ui, back: bool, enabled: bool, hint: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, hint));
    if enabled && response.hovered() {
        ui.painter().circle_filled(rect.center(), 14.0, HOVER);
    }
    let color = if enabled { FG } else { RULE };
    let (c, s) = (rect.center(), 5.0);
    let dir = if back { -1.0 } else { 1.0 };
    let tip = pos2(c.x + dir * s * 0.6, c.y);
    let stroke = Stroke::new(1.8, color);
    ui.painter()
        .line_segment([pos2(c.x - dir * s * 0.6, c.y - s), tip], stroke);
    ui.painter()
        .line_segment([pos2(c.x - dir * s * 0.6, c.y + s), tip], stroke);
    enabled && response.on_hover_text(hint).clicked()
}

/// Two crossing arrows, for shuffle.
pub fn paint_shuffle(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let (l, r, t, b) = (
        rect.left(),
        rect.right(),
        rect.top() + 2.0,
        rect.bottom() - 2.0,
    );
    painter.line_segment([pos2(l, t), pos2(r, b)], stroke);
    painter.line_segment([pos2(l, b), pos2(r, t)], stroke);
    for y in [t, b] {
        let tip = pos2(r, y);
        let inward = if y == t { 3.5 } else { -3.5 };
        painter.line_segment([tip, pos2(r - 4.0, y)], stroke);
        painter.line_segment([tip, pos2(r, y + inward)], stroke);
    }
}

/// A rounded loop with an arrow head, for repeat.
pub fn paint_repeat(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let body = rect.shrink2(vec2(0.0, 2.5));
    painter.rect_stroke(
        body,
        CornerRadius::same(4),
        stroke,
        egui::StrokeKind::Inside,
    );
    let tip = pos2(body.center().x + 3.0, body.top());
    painter.line_segment([tip, pos2(tip.x - 3.5, tip.y - 3.0)], stroke);
    painter.line_segment([tip, pos2(tip.x - 3.5, tip.y + 3.0)], stroke);
}

/// A small painted button that is lit while what it stands for is on.
pub fn mode_button(
    ui: &mut Ui,
    name: &str,
    hint: &str,
    on: bool,
    paint: fn(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if response.hovered() {
        ui.painter().circle_filled(rect.center(), 14.0, HOVER);
    }
    let color = if on {
        ACCENT
    } else if response.hovered() {
        FG
    } else {
        DIM
    };
    paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(15.0, 14.0)),
        color,
    );
    response.on_hover_text(hint)
}

/// A microphone, for lyrics.
pub fn paint_lyrics(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let stroke = Stroke::new(1.5, color);
    // The head, the cradle around it, the stem and the foot.
    let head = Rect::from_center_size(pos2(c.x, c.y - 2.5), vec2(5.0, 8.5));
    painter.rect_filled(head, CornerRadius::same(3), color);
    let (left, right, top, bottom) = (c.x - 4.5, c.x + 4.5, c.y - 1.5, c.y + 3.0);
    painter.line_segment([pos2(left, top), pos2(left, bottom - 2.0)], stroke);
    painter.line_segment([pos2(right, top), pos2(right, bottom - 2.0)], stroke);
    painter.line_segment([pos2(left, bottom - 2.0), pos2(c.x - 2.0, bottom)], stroke);
    painter.line_segment([pos2(right, bottom - 2.0), pos2(c.x + 2.0, bottom)], stroke);
    painter.line_segment([pos2(c.x - 2.0, bottom), pos2(c.x + 2.0, bottom)], stroke);
    painter.line_segment([pos2(c.x, bottom), pos2(c.x, c.y + 6.0)], stroke);
    painter.line_segment(
        [pos2(c.x - 3.0, c.y + 6.5), pos2(c.x + 3.0, c.y + 6.5)],
        stroke,
    );
}

/// A list with the playing mark beside its first line, for the queue.
pub fn paint_queue(painter: &egui::Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let (left, right) = (rect.left(), rect.right());
    for (line, y) in [rect.top() + 2.0, rect.center().y, rect.bottom() - 2.0]
        .into_iter()
        .enumerate()
    {
        let start = if line == 0 { left + 5.5 } else { left };
        painter.line_segment([pos2(start, y), pos2(right, y)], stroke);
    }
    let y = rect.top() + 2.0;
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(left, y - 2.8),
            pos2(left + 3.8, y),
            pos2(left, y + 2.8),
        ],
        color,
        Stroke::NONE,
    ));
}
