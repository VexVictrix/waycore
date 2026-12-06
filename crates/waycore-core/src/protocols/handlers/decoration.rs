//! `zxdg_decoration_manager_v1` (xdg-decoration): agreeing who draws a
//! window's title bar and border.
//!
//! An app that can do without its own title bar creates a decoration object
//! for its window and may say which mode it prefers. We ask the decorator
//! plugin, which decides, and the answer goes out with the window's next
//! `configure`. An app that never creates the object draws its own (CSD).

use smithay::{
    reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode,
    wayland::shell::xdg::{ToplevelSurface, decoration::XdgDecorationHandler},
};

use crate::{Waycore, integration::plugins::from_xdg};

impl XdgDecorationHandler for Waycore {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.update_deco(&toplevel, |m| {
            m.has_deco_object = true;
            m.client_deco_pref = None;
        });
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: Mode) {
        self.update_deco(&toplevel, |m| m.client_deco_pref = from_xdg(mode));
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.update_deco(&toplevel, |m| m.client_deco_pref = None);
    }

    fn decoration_destroyed(&mut self, toplevel: ToplevelSurface) {
        // Smithay has already reset the mode; the app draws its own again.
        if let Some(window) = self.window_for_surface(toplevel.wl_surface()) {
            self.with_meta(&window, |m| {
                m.has_deco_object = false;
                m.client_deco_pref = None;
                m.decoration = None;
            });
        }
        self.queue_redraw();
    }
}

impl Waycore {
    fn update_deco(
        &mut self,
        toplevel: &ToplevelSurface,
        f: impl FnOnce(&mut crate::compositor::windows::WindowMeta),
    ) {
        let Some(window) = self.window_for_surface(toplevel.wl_surface()) else {
            return;
        };
        self.with_meta(&window, f);
        self.apply_deco_mode(&window);
    }
}
