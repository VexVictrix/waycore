//! Input events as [`InputFilter`](crate::InputFilter)s see them.

use serde::{Deserialize, Serialize};

use crate::{Point, WindowId};

/// Modifier keys held during an input event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Super / Windows / Command key.
    pub logo: bool,
}

/// A key press or release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    /// The key's xkb name in the first Latin layout, *without* Shift applied:
    /// `"q"`, `"Return"`, `"F1"`, `"space"`. Using the unshifted Latin name
    /// keeps bindings on the same physical keys with any layout.
    pub name: String,
    /// The same key as a raw xkb keysym number.
    pub keysym: u32,
    pub mods: Modifiers,
    pub pressed: bool,
}

/// A pointer button press or release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerEvent {
    /// Linux button code: 0x110 left, 0x111 right, 0x112 middle.
    pub button: u32,
    pub pressed: bool,
    pub mods: Modifiers,
    /// Pointer position, global coordinates.
    pub position: Point,
    /// The window under the pointer (its content or its frame), if any.
    pub window: Option<WindowId>,
}

impl PointerEvent {
    pub const BTN_LEFT: u32 = 0x110;
    pub const BTN_RIGHT: u32 = 0x111;
    pub const BTN_MIDDLE: u32 = 0x112;
}

/// What an input filter decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Let the next filter (and finally the focused app) see the event.
    Pass,
    /// Swallow the event. Its release is swallowed too.
    Consume,
}
