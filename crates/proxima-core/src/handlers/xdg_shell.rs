//! `xdg_wm_base` (xdg-shell): windows and popups.
//!
//! - A *toplevel* is an application window.
//! - A *popup* is a menu or tooltip attached to a parent surface. The client
//!   describes where it wants it with a *positioner* ("below this button,
//!   flip up if there's no room"); the compositor picks the final spot.

use smithay::{
    desktop::{PopupKind, Window, find_popup_root_surface, get_popup_toplevel_coords},
    input::{
        Seat,
        pointer::{Focus, GrabStartData as PointerGrabStartData},
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Resource,
            protocol::{wl_seat, wl_surface::WlSurface},
        },
    },
    utils::{Point, Rectangle, Serial},
    wayland::shell::xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState},
};

use crate::{
    Proxima,
    grabs::{MoveSurfaceGrab, ResizeSurfaceGrab},
};

impl XdgShellHandler for Proxima {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface);
        let id = self.next_window_id();
        window.user_data().insert_if_missing(|| id);
        tracing::debug!(%id, "new window");

        // Placement is policy: the `wm-floating` plugin takes this over in M3.
        // For now, cascade new windows from the top-left of the first output.
        let origin = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
            .map(|g| g.loc)
            .unwrap_or_default();
        let step = 32 * (self.space.elements().len() as i32 % 10);
        self.space.map_element(
            window.clone(),
            origin + Point::from((40 + step, 40 + step)),
            false,
        );

        // New windows get keyboard focus, so a freshly opened terminal takes typing.
        self.focus_window(Some(&window));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        let was_focused = self.focused_window().as_ref() == Some(&window);
        self.space.unmap_elem(&window);
        if was_focused {
            // Hand focus to the window that is now on top.
            let top = self.space.elements().next_back().cloned();
            self.focus_window(top.as_ref());
        }
        self.queue_redraw();
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        if let Err(err) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::warn!(?err, "failed to track popup");
        }
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    /// The client asked to be moved, typically because its title bar was dragged.
    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::from_resource(&seat) else {
            return;
        };
        let wl_surface = surface.wl_surface();
        let Some(start_data) = check_grab(&seat, wl_surface, serial) else {
            return;
        };
        let Some(window) = self.window_for_surface(wl_surface) else {
            return;
        };
        let Some(initial_window_location) = self.space.element_location(&window) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else { return };

        let grab = MoveSurfaceGrab {
            start_data,
            window,
            initial_window_location,
        };
        pointer.set_grab(self, grab, serial, Focus::Clear);
    }

    /// The client asked to be resized, typically because its border was dragged.
    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let Some(seat) = Seat::from_resource(&seat) else {
            return;
        };
        let wl_surface = surface.wl_surface();
        let Some(start_data) = check_grab(&seat, wl_surface, serial) else {
            return;
        };
        let Some(window) = self.window_for_surface(wl_surface) else {
            return;
        };
        let Some(location) = self.space.element_location(&window) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else { return };

        let initial_rect = Rectangle::new(location, window.geometry().size);
        let grab = ResizeSurfaceGrab::start(start_data, window, edges.into(), initial_rect);
        pointer.set_grab(self, grab, serial, Focus::Clear);
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {
        // Popup grabs (a menu that closes when you click elsewhere) come with
        // the popup work in M2. Without the grab, menus still open and work.
        tracing::debug!("popup grab requested; not supported yet");
    }
}

/// Checks that a move/resize request really follows a click on that window.
///
/// Clients pass the *serial* of the input event that triggered the request.
/// Accepting only serials of a currently held button stops a client from
/// grabbing the pointer whenever it likes.
fn check_grab(
    seat: &Seat<Proxima>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<PointerGrabStartData<Proxima>> {
    let pointer = seat.get_pointer()?;
    if !pointer.has_grab(serial) {
        return None;
    }
    let start_data = pointer.grab_start_data()?;
    let (focus, _) = start_data.focus.as_ref()?;
    // The click must have been on a surface of the same client.
    if !focus.id().same_client_as(&surface.id()) {
        return None;
    }
    Some(start_data)
}

impl Proxima {
    /// Keeps a popup inside the output it would appear on (flip or slide it).
    ///
    /// Positioner geometry is relative to the parent window, so the output
    /// rectangle is translated into that coordinate system first.
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(window) = self.window_for_surface(&root) else {
            return;
        };
        let Some(window_geo) = self.space.element_geometry(&window) else {
            return;
        };
        let Some(output_geo) = self
            .space
            .outputs_for_element(&window)
            .first()
            .or_else(|| self.space.outputs().next())
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };

        let mut target = output_geo;
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= window_geo.loc;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
