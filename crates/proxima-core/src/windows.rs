//! Operations that work on both kinds of window.
//!
//! A Smithay `Window` wraps either an xdg-shell toplevel (a Wayland app) or
//! an [`X11Surface`](smithay::xwayland::X11Surface) (an X11 app through
//! Xwayland). They're told things differently:
//! - A Wayland app gets a `configure` with a size and decides when to
//!   commit; its position is ours alone and it never learns it.
//! - An X11 app gets `ConfigureWindow` with position *and* size, and X11
//!   apps do use their position (to place their own menus), so every move
//!   must be sent to the X server too.
//!
//! The rest of the core calls these helpers instead of matching on the kind.

use proxima_plugin_api::Rect;
use smithay::{desktop::Window, utils::Rectangle};

use crate::{Proxima, focus::KeyboardFocusTarget};

impl Proxima {
    /// What to give keyboard focus to for this window.
    pub fn focus_target(&self, window: &Window) -> Option<KeyboardFocusTarget> {
        if let Some(x11) = window.x11_surface() {
            return Some(KeyboardFocusTarget::X11(x11.clone()));
        }
        window
            .toplevel()
            .map(|t| KeyboardFocusTarget::Surface(t.wl_surface().clone()))
    }

    /// Politely asks the window to close.
    pub fn close_window(&self, window: &Window) {
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_close();
        } else if let Some(x11) = window.x11_surface()
            && let Err(err) = x11.close()
        {
            tracing::warn!(?err, "couldn't ask the X11 window to close");
        }
    }

    /// Moves a mapped window's content to `(x, y)`, keeping its size.
    pub fn place_window(&mut self, window: &Window, x: i32, y: i32) {
        self.space.map_element(window.clone(), (x, y), false);
        self.sync_x11_geometry(window);
        self.queue_redraw();
    }

    /// Tells the app its new content size (and, for X11, position).
    pub fn configure_window(&mut self, window: &Window, content: Rect) {
        let size = (content.w.max(1), content.h.max(1));
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| s.size = Some(size.into()));
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
        } else if let Some(x11) = window.x11_surface()
            && let Err(err) = x11.configure(Rectangle::new((content.x, content.y).into(), size.into()))
        {
            tracing::warn!(?err, "couldn't configure the X11 window");
        }
    }

    /// For X11 windows: sends the window's current position and size to the
    /// X server, after we moved it.
    pub fn sync_x11_geometry(&self, window: &Window) {
        let Some(x11) = window.x11_surface() else { return };
        let Some(loc) = self.space.element_location(window) else {
            return;
        };
        let size = x11.geometry().size;
        if let Err(err) = x11.configure(Rectangle::new(loc, size)) {
            tracing::debug!(?err, "couldn't move the X11 window");
        }
    }
}
