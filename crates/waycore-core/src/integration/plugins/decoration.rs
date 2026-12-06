//! Negotiate decoration policy with Wayland and X11 clients.

use smithay::{
    desktop::Window,
    reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as XdgDecoMode,
};
use waycore_api::DecoMode;

use crate::{Waycore, compositor::windows::window_id};

fn to_xdg(mode: DecoMode) -> XdgDecoMode {
    match mode {
        DecoMode::ClientSide => XdgDecoMode::ClientSide,
        DecoMode::ServerSide => XdgDecoMode::ServerSide,
    }
}

pub fn from_xdg(mode: XdgDecoMode) -> Option<DecoMode> {
    match mode {
        XdgDecoMode::ClientSide => Some(DecoMode::ClientSide),
        XdgDecoMode::ServerSide => Some(DecoMode::ServerSide),
        _ => None,
    }
}

impl Waycore {
    /// Asks the decorator who should draw this window's frame and tells the
    /// app (in its next configure). Only for apps with an xdg-decoration object.
    pub fn apply_deco_mode(&mut self, window: &Window) {
        let Some(id) = window_id(window) else { return };
        if let Some(x11) = window.x11_surface() {
            // X11 apps can't negotiate; an app that draws its own frame says
            // so in its Motif hints (`is_decorated`).
            let pref = x11.is_decorated().then_some(DecoMode::ClientSide);
            let Some(info) = self.window_info(window) else {
                return;
            };
            let mode =
                self.with_plugins(|host, world, commands| host.deco_mode(world, commands, &info, pref));
            self.with_meta(window, |m| m.x11_ssd = mode == DecoMode::ServerSide);
            return;
        }
        let Some(meta) = self.windows.get(&id).filter(|m| m.has_deco_object) else {
            return;
        };
        let pref = meta.client_deco_pref;
        let Some(info) = self.window_info(window) else {
            return;
        };
        let mode = self.with_plugins(|host, world, commands| host.deco_mode(world, commands, &info, pref));
        tracing::debug!(%id, ?pref, ?mode, "decoration mode");
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| s.decoration_mode = Some(to_xdg(mode)));
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
        }
    }
}
