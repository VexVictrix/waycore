//! `xdg_wm_base` (xdg-shell): windows and popups.
//!
//! - A *toplevel* is an application window.
//! - A *popup* is a menu or tooltip attached to a parent surface. The client
//!   describes where it wants it with a *positioner* ("below this button,
//!   flip up if there's no room"); the compositor picks the final spot.

use smithay::{
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window, find_popup_root_surface,
        get_popup_toplevel_coords,
    },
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
    utils::{Rectangle, Serial},
    wayland::shell::xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState},
};

use waycore_api::{Event, WindowRequest};

use crate::{
    Waycore,
    compositor::windows::{WindowMeta, window_id},
    input::grabs::{MoveSurfaceGrab, ResizeSurfaceGrab},
};

impl XdgShellHandler for Waycore {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    /// A new window. It isn't shown yet: it first has to commit a buffer,
    /// and then the WM plugin places it (see `Waycore::map_new_window`).
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface);
        let id = self.next_window_id();
        window.user_data().insert_if_missing(|| id);
        self.windows.insert(id, WindowMeta::default());
        self.unmapped.push(window);
        tracing::debug!(%id, "new window");
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        let Some(id) = window_id(&window) else { return };
        let was_focused = self.focused_window().as_ref() == Some(&window);
        self.unmapped.retain(|w| w != &window);
        self.minimized.retain(|(w, _)| w != &window);
        self.space.unmap_elem(&window);
        if self.windows.remove(&id).is_some_and(|m| m.mapped) {
            tracing::info!(%id, "window closed");
            self.plugins.queue_event(Event::WindowClosed { id });
        }
        if was_focused {
            // Hand focus to the window that is now on top.
            let top = self.space.elements().next_back().cloned();
            self.focus_window(top.as_ref());
        }
        self.rearrange();
        self.queue_redraw();
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            self.check_window_ids(&window);
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            self.check_window_ids(&window);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.maximize_request_impl(&surface, true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.maximize_request_impl(&surface, false);
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            self.set_minimized(&window, true);
        }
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
        let Some(id) = window_id(&window) else { return };
        if !self.allow_request(WindowRequest::Move(id)) {
            return;
        }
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
        let Some(id) = window_id(&window) else { return };
        if !self.allow_request(WindowRequest::Resize(id)) {
            return;
        }
        let Some(location) = self.space.element_location(&window) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else { return };

        let initial_rect = Rectangle::new(location, window.geometry().size);
        let grab = ResizeSurfaceGrab::start(start_data, window, edges.into(), initial_rect);
        pointer.set_grab(self, grab, serial, Focus::Clear);
    }

    /// A popup (menu) asks for a grab: while it is open it gets all keyboard
    /// and pointer input, and a click outside it closes it ("dismiss").
    ///
    /// Like move/resize, the grab must follow a real click or key press: the
    /// serial is checked against the seat's current grab.
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Waycore>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        // The popup's root is a window or a layer surface (a panel's menu).
        let Some(root) =
            find_popup_root_surface(&kind)
                .ok()
                .and_then(|root| match self.window_for_surface(&root) {
                    Some(window) => window.toplevel().map(|t| t.wl_surface().clone()),
                    None => self.layer_for_surface(&root).map(|_| root),
                })
        else {
            return;
        };
        let root = crate::input::focus::KeyboardFocusTarget::Surface(root);
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };

        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial) || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }
}

/// Checks that a move/resize request really follows a click on that window.
///
/// Clients pass the *serial* of the input event that triggered the request.
/// Accepting only serials of a currently held button stops a client from
/// grabbing the pointer whenever it likes.
fn check_grab(
    seat: &Seat<Waycore>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<PointerGrabStartData<Waycore>> {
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

impl Waycore {
    /// A client asked to be (un)maximized, e.g. by double-clicking its own
    /// title bar. The WM may refuse; the client always gets a configure back,
    /// as xdg-shell requires.
    fn maximize_request_impl(&mut self, surface: &ToplevelSurface, maximize: bool) {
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        let Some(id) = window_id(&window) else { return };
        if !self.windows.get(&id).is_some_and(|m| m.mapped) {
            // Not on screen yet: remember it for when it is.
            self.with_meta(&window, |m| m.maximize_on_map = maximize);
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        }
        let req = if maximize {
            WindowRequest::Maximize(id)
        } else {
            WindowRequest::Unmaximize(id)
        };
        if self.allow_request(req) {
            self.set_maximized(&window, maximize);
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    /// Keeps a popup inside the output it would appear on (flip or slide it).
    ///
    /// Positioner geometry is relative to the parent window, so the output
    /// rectangle is translated into that coordinate system first.
    pub(crate) fn unconstrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        // A layer surface's popup: keep it on that layer surface's output.
        // Coordinates are relative to the layer surface.
        if let Some((output, layer)) = self.layer_for_surface(&root) {
            let Some(layer_loc) = smithay::desktop::layer_map_for_output(&output)
                .layer_geometry(&layer)
                .map(|g| g.loc)
            else {
                return;
            };
            let Some(output_geo) = self.space.output_geometry(&output) else {
                return;
            };
            let mut target = smithay::utils::Rectangle::from_size(output_geo.size);
            target.loc -= layer_loc;
            target.loc -= get_popup_toplevel_coords(&kind);
            popup.with_pending_state(|state| {
                state.geometry = state.positioner.get_unconstrained_geometry(target);
            });
            return;
        }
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
