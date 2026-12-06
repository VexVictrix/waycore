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

use crate::rendering::decorations::Decoration;
use smithay::{
    desktop::Window, reexports::wayland_server::protocol::wl_surface::WlSurface, utils::Rectangle,
    wayland::seat::WaylandFocus as _,
};
use waycore_api::{DecoMode, Insets, Rect, WindowId};

use crate::{Waycore, input::focus::KeyboardFocusTarget};

impl Waycore {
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

/// What the core remembers about each window, beyond Smithay's `Window`.
#[derive(Default)]
pub struct WindowMeta {
    /// On screen (first buffer committed and placed by the WM).
    pub mapped: bool,
    /// The client created an xdg-decoration object, i.e. it can do SSD.
    pub has_deco_object: bool,
    /// The mode the client asked for, if any.
    pub client_deco_pref: Option<DecoMode>,
    /// The drawn frame, while the window uses server-side decorations.
    pub decoration: Option<Decoration>,
    pub maximized: bool,
    /// X11 windows only: the decorator chose server-side decorations.
    pub x11_ssd: bool,
    /// Asked to be maximized before it was mapped.
    pub maximize_on_map: bool,
    /// The frame before maximizing, to restore it.
    pub restore: Option<Rect>,
    /// Last values reported to plugins, to detect changes.
    pub app_id: String,
    pub title: String,
}

/// The [`WindowId`] stored on a window when it was created.
pub fn window_id(window: &Window) -> Option<WindowId> {
    window.user_data().get::<WindowId>().copied()
}

impl Waycore {
    /// Hands out the next [`WindowId`]. Ids are never reused.
    pub fn next_window_id(&mut self) -> WindowId {
        let id = WindowId(self.next_window_id);
        self.next_window_id += 1;
        id
    }

    /// Finds the window (mapped or not, Wayland or X11) whose main surface
    /// is this one. Override-redirect X11 windows (menus) are skipped.
    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .chain(&self.unmapped)
            .chain(self.minimized.iter().map(|(w, _)| w))
            .filter(|w| window_id(w).is_some())
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
    }

    /// Finds the window for an X11 surface, override-redirect ones included.
    pub fn window_for_x11(&self, x11: &smithay::xwayland::X11Surface) -> Option<Window> {
        self.space
            .elements()
            .chain(self.minimized.iter().map(|(w, _)| w))
            .find(|w| w.x11_surface() == Some(x11))
            .cloned()
    }

    /// Finds a mapped window by id.
    pub fn window_by_id(&self, id: WindowId) -> Option<Window> {
        self.space
            .elements()
            .chain(self.minimized.iter().map(|(w, _)| w))
            .find(|w| window_id(w) == Some(id))
            .cloned()
    }

    /// Whether the window currently uses server-side decorations: the client
    /// acked a configure with mode `ServerSide` and a decorator is loaded.
    pub fn is_ssd(&self, window: &Window) -> bool {
        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
        if !self.plugins.has_decorator() {
            return false;
        }
        if window.x11_surface().is_some() {
            // X11 has no negotiation: the decorator decided when it mapped.
            return window_id(window)
                .and_then(|id| self.windows.get(&id))
                .is_some_and(|m| m.x11_ssd);
        }
        window.toplevel().is_some_and(|t| {
            t.with_committed_state(|s| s.and_then(|s| s.decoration_mode)) == Some(Mode::ServerSide)
        })
    }

    /// The decoration insets of a window (zero without server-side decorations).
    pub fn insets(&self, window: &Window) -> Insets {
        window_id(window)
            .and_then(|id| self.windows.get(&id))
            .and_then(|m| m.decoration.as_ref())
            .map(|d| d.layout.insets)
            .unwrap_or(Insets::ZERO)
    }

    /// The content rectangle of a mapped window, global coordinates.
    pub fn content_rect(&self, window: &Window) -> Option<Rect> {
        let loc = self.space.element_location(window)?;
        let size = window.geometry().size;
        Some(Rect::new(loc.x, loc.y, size.w, size.h))
    }

    /// The frame rectangle (content plus decorations) of a mapped window.
    pub fn frame_rect(&self, window: &Window) -> Option<Rect> {
        Some(self.insets(window).grow(self.content_rect(window)?))
    }
}

impl Waycore {
    /// Finds the window for a toplevel and runs `f` on its metadata.
    pub fn with_meta(
        &mut self,
        window: &Window,
        f: impl FnOnce(&mut crate::compositor::windows::WindowMeta),
    ) {
        if let Some(meta) = window_id(window).and_then(|id| self.windows.get_mut(&id)) {
            f(meta);
        }
    }

    /// The id of the window owning a toplevel surface, for events.
    pub fn id_for(&self, window: Option<&Window>) -> Option<WindowId> {
        window.and_then(window_id)
    }
}
