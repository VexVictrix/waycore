//! `xdg_activation_v1`: one app handing focus to another window.
//!
//! Example: you click a link in the terminal and Firefox (already running)
//! should come to the front. The terminal asks for an *activation token*,
//! passes it to Firefox, and Firefox asks the compositor to activate its window
//! with it. The compositor decides whether to honour that, which is how
//! Wayland prevents random apps from stealing focus.
//!
//! Policy (like anvil's): a token is only handed out to a client that just got
//! real user input (a key or pointer *enter* on our seat), and is valid for
//! 10 seconds. The WM plugin takes this decision over in M3.

use smithay::{
    input::Seat,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::xdg_activation::{
        XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
    },
};

use crate::Waycore;

/// How long a token may be used after it was created.
const TOKEN_LIFETIME_SECS: u64 = 10;

impl XdgActivationHandler for Waycore {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    /// Whether to hand out this token at all.
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let Some((serial, seat)) = data.serial else {
            return false;
        };
        if Seat::from_resource(&seat).as_ref() != Some(&self.seat) {
            return false;
        }
        // The serial must be from the latest keyboard or pointer *enter*,
        // i.e. the requesting client really is the one the user is using.
        let keyboard_enter = self.seat.get_keyboard().and_then(|k| k.last_enter());
        let pointer_enter = self.seat.get_pointer().and_then(|p| p.last_enter());
        [keyboard_enter, pointer_enter]
            .into_iter()
            .flatten()
            .any(|last| serial.is_no_older_than(&last))
    }

    fn request_activation(
        &mut self,
        _token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if data.timestamp.elapsed().as_secs() >= TOKEN_LIFETIME_SECS {
            tracing::debug!("activation token expired; ignoring");
            return;
        }
        match self.window_for_surface(&surface) {
            Some(window) => {
                self.set_minimized(&window, false);
                self.focus_window(Some(&window));
            }
            None => tracing::debug!("activation for a surface that isn't a mapped window"),
        }
    }
}
