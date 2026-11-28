//! Backends connect Proxima to a screen and input devices.
//!
//! - [`winit`]: runs Proxima as a window inside your current desktop. Used for
//!   development until M4.
//! - `udev` (M4): real hardware through DRM/KMS, libinput and libseat.

pub mod winit;

use smithay::{desktop::Space, desktop::Window, reexports::wayland_server::DisplayHandle};

use crate::Proxima;

/// The active backend. Chosen at startup; lives in [`Proxima`].
pub enum Backend {
    Winit(winit::WinitData),
}

impl Backend {
    /// Advertises the backend's outputs to clients and places them in the space.
    pub fn init_outputs(&mut self, dh: &DisplayHandle, space: &mut Space<Window>) {
        match self {
            Self::Winit(data) => {
                data.output.create_global::<Proxima>(dh);
                space.map_output(&data.output, (0, 0));
            }
        }
    }

    /// Asks for a new frame to be drawn as soon as the display is ready.
    pub fn schedule_render(&mut self) {
        match self {
            Self::Winit(data) => data.backend.window().request_redraw(),
        }
    }
}
