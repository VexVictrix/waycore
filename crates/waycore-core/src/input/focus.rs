//! What can have keyboard focus.
//!
//! Smithay's seat is generic over its focus type (DESIGN.md section 4,
//! "Input"). For Wayland apps a plain surface is enough. An X11 window needs
//! more: the X server must be told which window has input focus
//! (`SetInputFocus` / `WM_TAKE_FOCUS`), which Smithay's [`X11Surface`] does
//! when it gets focus. So keyboard focus is this enum. Pointer focus stays a
//! plain surface: Xwayland reads the pointer from its Wayland surfaces.

use std::borrow::Cow;

use smithay::{
    backend::input::{InputTime, KeyState},
    desktop::{PopupKind, Window},
    input::{
        Seat,
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
    },
    reexports::wayland_server::{backend::ObjectId, protocol::wl_surface::WlSurface},
    utils::{IsAlive, Serial},
    wayland::seat::WaylandFocus,
    xwayland::X11Surface,
};

use crate::Waycore;

/// A keyboard focus: a Wayland surface (window or popup) or an X11 window.
// An `X11Surface` is big, but focus changes are rare and boxing it would
// only make matching on the enum clumsier.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum KeyboardFocusTarget {
    Surface(WlSurface),
    X11(X11Surface),
}

impl IsAlive for KeyboardFocusTarget {
    fn alive(&self) -> bool {
        match self {
            Self::Surface(s) => s.alive(),
            Self::X11(x) => x.alive(),
        }
    }
}

impl WaylandFocus for KeyboardFocusTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Self::Surface(s) => Some(Cow::Borrowed(s)),
            Self::X11(x) => x.wl_surface().map(Cow::Owned),
        }
    }

    fn same_client_as(&self, object_id: &ObjectId) -> bool {
        match self {
            Self::Surface(s) => s.same_client_as(object_id),
            Self::X11(x) => x.same_client_as(object_id),
        }
    }
}

/// Popups take keyboard focus while they have a grab.
impl From<PopupKind> for KeyboardFocusTarget {
    fn from(popup: PopupKind) -> Self {
        Self::Surface(popup.wl_surface().clone())
    }
}

impl From<WlSurface> for KeyboardFocusTarget {
    fn from(surface: WlSurface) -> Self {
        Self::Surface(surface)
    }
}

/// Smithay's popup grab needs to turn keyboard focus into pointer focus.
/// Popup grabs exist only for Wayland popups, whose focus is always a
/// `Surface`; an X11 window maps to its Wayland surface.
impl From<KeyboardFocusTarget> for WlSurface {
    fn from(target: KeyboardFocusTarget) -> Self {
        match target {
            KeyboardFocusTarget::Surface(s) => s,
            KeyboardFocusTarget::X11(x) => x.wl_surface().expect("popup grabs only involve Wayland surfaces"),
        }
    }
}

impl KeyboardTarget<Waycore> for KeyboardFocusTarget {
    fn enter(&self, seat: &Seat<Waycore>, data: &mut Waycore, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match self {
            Self::Surface(s) => KeyboardTarget::enter(s, seat, data, keys, serial),
            Self::X11(x) => KeyboardTarget::enter(x, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<Waycore>, data: &mut Waycore, serial: Serial) {
        match self {
            Self::Surface(s) => KeyboardTarget::leave(s, seat, data, serial),
            Self::X11(x) => KeyboardTarget::leave(x, seat, data, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<Waycore>,
        data: &mut Waycore,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            Self::Surface(s) => KeyboardTarget::key(s, seat, data, key, state, serial, time),
            Self::X11(x) => KeyboardTarget::key(x, seat, data, key, state, serial, time),
        }
    }

    fn modifiers(&self, seat: &Seat<Waycore>, data: &mut Waycore, modifiers: ModifiersState, serial: Serial) {
        match self {
            Self::Surface(s) => KeyboardTarget::modifiers(s, seat, data, modifiers, serial),
            Self::X11(x) => KeyboardTarget::modifiers(x, seat, data, modifiers, serial),
        }
    }
}

impl Waycore {
    /// The window that has keyboard focus, if any.
    pub fn focused_window(&self) -> Option<Window> {
        match self.seat.get_keyboard()?.current_focus()? {
            KeyboardFocusTarget::Surface(surface) => self.window_for_surface(&surface),
            KeyboardFocusTarget::X11(x11) => self.window_for_x11(&x11),
        }
    }
}
