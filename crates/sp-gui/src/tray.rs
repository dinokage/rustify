//! A menu-bar item with the transport and a way back to the window.
//!
//! macOS only for now: the Linux tray needs GTK, and nothing here has been
//! tried on Windows.

use eframe::egui;
use sp_core::CoreHandle;

#[cfg(target_os = "macos")]
mod platform {
    use std::sync::Arc;

    use eframe::egui;
    use sp_core::{AppCommand, CoreHandle};
    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    const EDGE: u32 = 36;

    /// A filled disc with a play triangle cut out of it. Only the alpha
    /// channel matters: the system tints a template icon itself.
    fn icon() -> Option<Icon> {
        let mut rgba = Vec::with_capacity((EDGE * EDGE * 4) as usize);
        let (centre, radius) = (
            f32::from(EDGE as u16) / 2.0,
            f32::from(EDGE as u16) / 2.0 - 2.0,
        );
        for y in 0..EDGE {
            for x in 0..EDGE {
                let (dx, dy) = (x as f32 + 0.5 - centre, y as f32 + 0.5 - centre);
                let inside = (dx * dx + dy * dy).sqrt() <= radius;
                // The triangle points right; its edges slope from the tip.
                let in_triangle = dx > -5.0 && dx < 8.0 && dy.abs() < (8.0 - dx) * 0.62;
                let alpha = if inside && !in_triangle { 255 } else { 0 };
                rgba.extend_from_slice(&[0, 0, 0, alpha]);
            }
        }
        Icon::from_rgba(rgba, EDGE, EDGE).ok()
    }

    pub struct Tray {
        icon: TrayIcon,
        shown: Option<String>,
    }

    impl Tray {
        pub fn start(core: CoreHandle, ctx: egui::Context) -> Option<Self> {
            let menu = Menu::new();
            let item = |id: &str, text: &str| MenuItem::with_id(id, text, true, None);
            let entries = [
                item("toggle", "Play / Pause"),
                item("next", "Next"),
                item("previous", "Previous"),
            ];
            let (show, quit) = (item("show", "Show Window"), item("quit", "Quit"));
            for entry in &entries {
                menu.append(entry).ok()?;
            }
            menu.append(&PredefinedMenuItem::separator()).ok()?;
            menu.append(&show).ok()?;
            menu.append(&quit).ok()?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(sp_core::APP_NAME)
                .with_icon_templated(icon()?)
                .build()
                .map_err(|error| tracing::info!(%error, "running without a menu-bar item"))
                .ok()?;
            // One handler serves the whole process; ours is the only menu.
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let chosen = |id: &str| event.id() == &MenuId::new(id);
                if chosen("toggle") {
                    core.try_send(AppCommand::TogglePlayPause);
                } else if chosen("next") {
                    core.try_send(AppCommand::Next);
                } else if chosen("previous") {
                    core.try_send(AppCommand::Previous);
                } else if chosen("show") {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                } else if chosen("quit") {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ctx.request_repaint();
            })));
            Some(Self { icon, shown: None })
        }

        pub fn show_track(&mut self, title: Option<&str>) {
            if self.shown.as_deref() == title {
                return;
            }
            self.shown = title.map(str::to_owned);
            let tip = title.unwrap_or(sp_core::APP_NAME);
            if let Err(error) = self.icon.set_tooltip(Some(tip)) {
                tracing::debug!(%error, "could not update the menu-bar tooltip");
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use eframe::egui;
    use sp_core::CoreHandle;

    pub struct Tray;

    impl Tray {
        pub fn start(_core: CoreHandle, _ctx: egui::Context) -> Option<Self> {
            None
        }

        pub fn show_track(&mut self, _title: Option<&str>) {}
    }
}

/// The menu-bar item, where the platform has one.
pub struct Tray(platform::Tray);

impl Tray {
    /// Adds the item. Must be called on the main thread once the window's
    /// event loop exists. `None` where there is no menu bar to add to, or
    /// the system refused.
    pub fn start(core: CoreHandle, ctx: egui::Context) -> Option<Self> {
        platform::Tray::start(core, ctx).map(Self)
    }

    /// Shows what is playing as the item's tooltip.
    pub fn show_track(&mut self, title: Option<&str>) {
        self.0.show_track(title);
    }
}
