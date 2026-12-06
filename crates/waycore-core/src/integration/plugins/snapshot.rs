//! Public API snapshots of compositor state.

use smithay::{
    desktop::Window,
    output::Output,
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};
use waycore_api::{DecoMode, OutputId, OutputInfo, Rect, WindowInfo, World};

use crate::{Waycore, compositor::windows::window_id};

/// A stable id for an output, stored in its user data on first use.
pub fn output_id(output: &Output) -> OutputId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    *output
        .user_data()
        .get_or_insert(|| OutputId(NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// The app id and title a window's client set.
pub fn toplevel_ids(window: &Window) -> (String, String) {
    if let Some(x11) = window.x11_surface() {
        // X11's WM_CLASS plays the role of the app id.
        return (x11.class(), x11.title());
    }
    let Some(toplevel) = window.toplevel() else {
        return Default::default();
    };
    with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok())
            .map(|data| {
                (
                    data.app_id.clone().unwrap_or_default(),
                    data.title.clone().unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    })
}

impl Waycore {
    /// A plugin's view of one window. Unmapped windows report position (0, 0).
    pub fn window_info(&self, window: &Window) -> Option<WindowInfo> {
        let id = window_id(window)?;
        let (app_id, title) = toplevel_ids(window);
        let rect = self.content_rect(window).unwrap_or_else(|| {
            let size = window.geometry().size;
            Rect::new(0, 0, size.w, size.h)
        });
        let focused = self.focused_window().as_ref() == Some(window);
        Some(WindowInfo {
            id,
            app_id,
            title,
            rect,
            frame: self.insets(window).grow(rect),
            focused,
            maximized: self.windows.get(&id).is_some_and(|m| m.maximized),
            decorations: if self.is_ssd(window) {
                DecoMode::ServerSide
            } else {
                DecoMode::ClientSide
            },
        })
    }

    pub fn output_infos(&self) -> Vec<OutputInfo> {
        self.space
            .outputs()
            .filter_map(|o| {
                let g = self.space.output_geometry(o)?;
                Some(OutputInfo {
                    id: output_id(o),
                    name: o.name(),
                    rect: Rect::new(g.loc.x, g.loc.y, g.size.w, g.size.h),
                    work_area: self.work_area(o),
                })
            })
            .collect()
    }

    /// The read-only snapshot plugins get with every call.
    pub fn world(&self) -> World {
        let cursor = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        World {
            windows: self
                .space
                .elements()
                .filter_map(|w| self.window_info(w))
                .collect(),
            outputs: self.output_infos(),
            focused: self.focused_window().as_ref().and_then(window_id),
            cursor: waycore_api::Point::new(cursor.x as i32, cursor.y as i32),
            settings: waycore_api::Settings {
                nested: self.backend.is_nested(),
            },
        }
    }
}
