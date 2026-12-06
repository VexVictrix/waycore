//! Apply window-management decisions returned by plugins.

use smithay::{desktop::Window, reexports::wayland_protocols::xdg::shell::server::xdg_toplevel};
use waycore_api::{Command, Event, Insets, Rect, WindowRequest};

use crate::{Waycore, compositor::windows::window_id};

use super::snapshot::toplevel_ids;

impl Waycore {
    /// A window committed its first buffer: let the WM place it, show it and
    /// focus it.
    pub fn map_new_window(&mut self, window: Window) {
        let Some(id) = window_id(&window) else { return };
        self.unmapped.retain(|w| w != &window);
        let Some(mut info) = self.window_info(&window) else {
            return;
        };

        // The frame it will get, so the WM places frame + content together.
        let insets = if self.is_ssd(&window) {
            self.with_plugins(|host, world, commands| host.deco_layout(world, commands, &info))
                .map(|l| l.insets)
                .unwrap_or(Insets::ZERO)
        } else {
            Insets::ZERO
        };
        info.frame = insets.grow(info.rect);

        let placement = self.with_plugins(|host, world, commands| host.place(world, commands, &info));
        let position = placement.map(|p| p.position).unwrap_or_else(|| {
            // No window manager (unknown name, or it crashed): top-left corner.
            let area = self.output_infos().first().map(|o| o.rect).unwrap_or_default();
            waycore_api::Point::new(area.x + 40, area.y + 40)
        });
        let content = Rect::new(
            position.x + insets.left,
            position.y + insets.top,
            info.rect.w,
            info.rect.h,
        );

        let (app_id, title) = toplevel_ids(&window);
        let maximize = self.windows.get_mut(&id).is_some_and(|meta| {
            meta.mapped = true;
            meta.app_id = app_id.clone();
            meta.title = title.clone();
            std::mem::take(&mut meta.maximize_on_map)
        });
        self.place_window(&window, content.x, content.y);
        tracing::info!(%id, %app_id, %title, x = content.x, y = content.y, "window mapped");

        if let Some(size) = placement.and_then(|p| p.size) {
            let frame = Rect::new(position.x, position.y, size.w, size.h);
            self.set_frame(&window, frame);
        }
        if maximize {
            self.set_maximized(&window, true);
        }
        self.focus_window(Some(&window));
        // Draw the frame now, so the event below reports it.
        self.refresh_decorations();
        if let Some(info) = self.window_info(&window) {
            self.plugins.queue_event(Event::WindowOpened { window: info });
        }
        self.rearrange();
    }

    /// A mapped window's title or app id may have changed: tell plugins.
    pub fn check_window_ids(&mut self, window: &Window) {
        let Some(id) = window_id(window) else { return };
        let (app_id, title) = toplevel_ids(window);
        let Some(meta) = self.windows.get_mut(&id).filter(|m| m.mapped) else {
            return;
        };
        let mut events = Vec::new();
        if meta.title != title {
            meta.title = title.clone();
            events.push(Event::WindowTitleChanged { id, title });
        }
        if meta.app_id != app_id {
            meta.app_id = app_id.clone();
            events.push(Event::WindowAppIdChanged { id, app_id });
        }
        events.into_iter().for_each(|e| self.plugins.queue_event(e));
    }

    /// Asks the WM for new frames after windows or outputs changed.
    pub fn rearrange(&mut self) {
        for output in self.output_infos() {
            let frames = self.with_plugins(|host, world, commands| host.arrange(world, commands, output.id));
            self.commands.extend(
                frames
                    .into_iter()
                    .map(|(id, rect)| Command::SetGeometry(id, rect)),
            );
        }
    }

    /// Asks the WM about a client's own request. Allowed without a WM.
    pub fn allow_request(&mut self, req: WindowRequest) -> bool {
        self.with_plugins(|host, world, commands| host.on_request(world, commands, &req))
            == waycore_api::RequestReply::Allow
    }

    /// Places a window's frame; the app is told the content size.
    pub fn set_frame(&mut self, window: &Window, frame: Rect) {
        let content = self.insets(window).shrink(frame);
        self.space
            .map_element(window.clone(), (content.x, content.y), false);
        self.configure_window(window, content);
        self.queue_redraw();
    }

    /// The insets a window would have with `maximized` set (the decorator may
    /// draw maximized windows differently).
    fn insets_if(&mut self, window: &Window, maximized: bool) -> Insets {
        if !self.is_ssd(window) {
            return Insets::ZERO;
        }
        let Some(mut info) = self.window_info(window) else {
            return Insets::ZERO;
        };
        info.maximized = maximized;
        self.with_plugins(|host, world, commands| host.deco_layout(world, commands, &info))
            .map(|l| l.insets)
            .unwrap_or(Insets::ZERO)
    }

    /// Maximizes a window to its output, or restores its earlier frame.
    pub fn set_maximized(&mut self, window: &Window, maximized: bool) {
        let Some(id) = window_id(window) else { return };
        if self.windows.get(&id).is_none_or(|m| m.maximized == maximized) {
            return;
        }
        let content = if maximized {
            let Some(area) = self.maximize_area(window) else {
                return;
            };
            let restore = self.frame_rect(window);
            let insets = self.insets_if(window, true);
            if let Some(meta) = self.windows.get_mut(&id) {
                meta.restore = restore;
            }
            insets.shrink(area)
        } else {
            let restore = self.windows.get_mut(&id).and_then(|m| m.restore.take());
            let insets = self.insets_if(window, false);
            match restore {
                Some(frame) => insets.shrink(frame),
                // Maximized before it was ever mapped: no earlier frame.
                None => {
                    let c = self.content_rect(window).unwrap_or_default();
                    Rect::new(c.x + 40, c.y + 40, c.w * 2 / 3, c.h * 2 / 3)
                }
            }
        };
        if let Some(meta) = self.windows.get_mut(&id) {
            meta.maximized = maximized;
        }
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| {
                if maximized {
                    s.states.set(xdg_toplevel::State::Maximized);
                } else {
                    s.states.unset(xdg_toplevel::State::Maximized);
                }
            });
        } else if let Some(x11) = window.x11_surface() {
            let _ = x11.set_maximized(maximized);
        }
        self.space
            .map_element(window.clone(), (content.x, content.y), false);
        self.configure_window(window, content);
        self.queue_redraw();
    }

    /// The area a maximized window fills: its output's work area (the
    /// screen minus panels).
    fn maximize_area(&self, window: &Window) -> Option<Rect> {
        let output = self
            .space
            .outputs_for_element(window)
            .first()
            .cloned()
            .or_else(|| self.space.outputs().next().cloned())?;
        Some(self.work_area(&output))
    }

    /// Fits maximized windows to their work area again (a panel appeared,
    /// went away or changed size).
    pub fn refit_maximized(&mut self) {
        let maximized: Vec<Window> = self
            .space
            .elements()
            .filter(|w| {
                window_id(w)
                    .and_then(|id| self.windows.get(&id))
                    .is_some_and(|m| m.maximized)
            })
            .cloned()
            .collect();
        for window in maximized {
            let Some(area) = self.maximize_area(&window) else {
                continue;
            };
            let content = self.insets_if(&window, true).shrink(area);
            self.space
                .map_element(window.clone(), (content.x, content.y), false);
            self.configure_window(&window, content);
        }
        self.queue_redraw();
    }
}
