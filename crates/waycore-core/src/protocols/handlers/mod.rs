//! Smithay protocol handlers, one module per protocol.
//!
//! In Smithay, each Wayland protocol comes as a pair: a `*State` object that
//! advertises the protocol to clients as a *global* (see [`Waycore::new`]), and
//! a `*Handler` trait that we implement on [`Waycore`] to react to client
//! requests.
//!
//! The [`delegate_dispatch2!`](smithay::delegate_dispatch2) call at the bottom
//! wires all of them up at once: it tells wayland-server "for every protocol
//! object, let Smithay's code decode the request, and let it call our handler
//! traits". (Older Smithay versions needed one `delegate_*!` macro per
//! protocol.)
//!
//! [`Waycore::new`]: crate::Waycore::new

mod buffers;
mod compositor;
mod data_device;
mod decoration;
pub mod foreign_toplevel;
mod layer_shell;
pub mod screencopy;
mod xdg_activation;
mod xdg_shell;

use smithay::{
    input::{Seat, SeatHandler, SeatState, pointer::CursorImageStatus},
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    wayland::{
        output::OutputHandler,
        pointer_constraints::PointerConstraintsHandler,
        selection::{data_device::set_data_device_focus, primary_selection::set_primary_focus},
    },
};

use smithay::wayland::seat::WaylandFocus as _;

use crate::{Waycore, input::focus::KeyboardFocusTarget};

/// `wl_seat`: keyboard and pointer.
impl SeatHandler for Waycore {
    // Smithay's seat is generic over "what can have focus". Keyboard focus
    // can be an X11 window (see `focus.rs`); the pointer always targets a
    // surface (a window's, a popup's or a layer surface's).
    type KeyboardFocus = KeyboardFocusTarget;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Waycore> {
        &mut self.seat_state
    }

    /// A client set the cursor: its own surface, a named shape, or hidden.
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.queue_redraw();
    }

    /// Caps Lock or Num Lock changed: light the keyboard LEDs.
    fn led_state_changed(&mut self, _seat: &Seat<Self>, leds: smithay::input::keyboard::LedState) {
        self.backend.set_leds(leds);
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&KeyboardFocusTarget>) {
        tracing::debug!(?focused, "keyboard focus changed");
        // Popups also take keyboard focus; only toplevels count for plugins.
        let window = match focused {
            Some(KeyboardFocusTarget::Surface(s)) => self.window_for_surface(s),
            Some(KeyboardFocusTarget::X11(x)) => self.window_for_x11(x),
            None => None,
        };
        let new = window.as_ref().and_then(crate::compositor::windows::window_id);
        if focused.is_none() || new.is_some() {
            let old = std::mem::replace(&mut self.last_focus, new);
            if old != new {
                self.plugins
                    .queue_event(waycore_api::Event::FocusChanged { old, new });
            }
        }
        // Only the focused client may read the clipboard.
        let client = focused
            .and_then(|f| f.wl_surface())
            .and_then(|s| self.display_handle.get_client(s.id()).ok());
        set_data_device_focus(&self.display_handle, seat, client.clone());
        if self.primary_selection_enabled {
            set_primary_focus(&self.display_handle, seat, client);
        }
    }
}

/// Pointer constraints (locking/confining the pointer, for games) are
/// post-MVP, but Smithay's `wl_pointer` code needs this trait. The default
/// methods ignore every constraint.
impl PointerConstraintsHandler for Waycore {}

/// Graphics tablets are post-MVP, but the cursor-shape protocol also
/// covers tablet pens, so Smithay asks for this trait. Pens would target
/// surfaces, like the pointer.
impl smithay::input::tablet::TabletSeatHandler for Waycore {
    type ToolFocus = WlSurface;
}

/// `wl_output`: nothing to customize; Smithay answers all requests.
impl OutputHandler for Waycore {}

smithay::delegate_dispatch2!(Waycore);
