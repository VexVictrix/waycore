//! Backends connect Waycore to a screen and input devices.
//!
//! - [`winit`]: runs Waycore as a window inside your current desktop, for
//!   development.
//! - [`udev`]: real hardware through DRM/KMS, libinput and libseat.
//!
//! Each backend picks the renderer (today Smithay's `GlesRenderer` in both)
//! and is the only code that names it. The rest of the core goes through
//! [`Backend`]'s methods and the generic helpers in [`crate::render`].

pub mod udev;
pub mod winit;

use smithay::{
    backend::{
        allocator::{dmabuf::Dmabuf, format::FormatSet},
        drm::DrmNode,
        renderer::ImportDma,
    },
    desktop::{Space, Window},
    input::keyboard::LedState,
    output::Output,
    reexports::wayland_server::DisplayHandle,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::Waycore;

/// The active backend. Chosen at startup; lives in [`Waycore`].
pub enum Backend {
    Winit(winit::WinitData),
    Udev(udev::UdevData),
}

impl Backend {
    /// Creates the globals that depend on the backend: one `wl_output` per
    /// monitor (also placed in the space) and `zwp_linux_dmabuf_v1`.
    pub fn init_globals(&mut self, dh: &DisplayHandle, space: &mut Space<Window>, dmabuf: &mut DmabufState) {
        match self {
            Self::Winit(data) => {
                data.output.create_global::<Waycore>(dh);
                space.map_output(&data.output, (0, 0));
                let (formats, node) = data.dmabuf_info();
                init_dmabuf_global(dh, formats, node, dmabuf);
            }
            // Monitors get their globals as they're found (`udev::register`).
            Self::Udev(data) => {
                let (formats, node) = data.gpu.dmabuf_info();
                init_dmabuf_global(dh, formats, node, dmabuf);
            }
        }
    }

    /// Whether Waycore runs inside another desktop (affects the Mod key and
    /// what the session environment may be exported to).
    pub fn is_nested(&self) -> bool {
        match self {
            Self::Winit(_) => true,
            Self::Udev(_) => false,
        }
    }

    /// Tries to import a client's dmabuf into the renderer, to check early
    /// that the GPU can read it. See [`import_dmabuf`].
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match self {
            Self::Winit(data) => import_dmabuf(data.backend.renderer(), dmabuf),
            Self::Udev(data) => import_dmabuf(&mut data.gpu.renderer, dmabuf),
        }
    }

    /// Switches to another VT. Only on hardware; nested, the host owns VTs.
    pub fn change_vt(&mut self, vt: i32) {
        if let Self::Udev(data) = self {
            data.change_vt(vt);
        }
    }

    /// Caps Lock / Num Lock lights on real keyboards.
    pub fn set_leds(&mut self, leds: LedState) {
        if let Self::Udev(data) = self {
            data.set_leds(leds);
        }
    }

    /// Switches a monitor's mode. Nested, the mode is the window's size.
    pub fn set_output_mode(&mut self, output: &Output, spec: waycore_config::ModeSpec) {
        match self {
            Self::Winit(_) => tracing::debug!("output modes can't be set nested; resize the window instead"),
            Self::Udev(data) => data.set_mode(output, spec),
        }
    }

    /// Re-applies touchpad and mouse settings (after a config reload).
    pub fn apply_input_config(&mut self, config: &waycore_config::Input) {
        if let Self::Udev(data) = self {
            data.apply_input_config(config);
        }
    }
}

impl Waycore {
    /// Draws a new frame as soon as each display is ready.
    pub fn schedule_render(&mut self) {
        match &mut self.backend {
            Backend::Winit(data) => data.backend.window().request_redraw(),
            Backend::Udev(_) => udev::render_all(self),
        }
    }
}

/// Advertises `zwp_linux_dmabuf_v1` with the `formats` the renderer can import.
///
/// A *dmabuf* is a buffer in GPU memory, shared between processes as a file
/// descriptor. GPU-drawn apps (GTK4, Firefox, games, anything using EGL or
/// Vulkan) hand us dmabufs so their frames never round-trip through CPU memory.
///
/// Version 4 of the protocol adds *feedback*: we tell clients which GPU (its
/// *render node*, e.g. `/dev/dri/renderD128`) we composite on, so they
/// allocate buffers there. Mesa's EGL needs v4. If the backend couldn't find
/// the render node we fall back to v3, which only lists formats.
fn init_dmabuf_global(
    dh: &DisplayHandle,
    formats: FormatSet,
    render_node: Option<DrmNode>,
    dmabuf: &mut DmabufState,
) {
    let feedback = render_node.and_then(|node| {
        DmabufFeedbackBuilder::new(node.dev_id(), formats.clone())
            .build()
            .inspect_err(|err| tracing::warn!(?err, "failed to build dmabuf feedback"))
            .ok()
            .map(|feedback| (node, feedback))
    });
    match feedback {
        Some((node, feedback)) => {
            tracing::info!(?node, "linux-dmabuf v4 (with feedback)");
            dmabuf.create_global_with_default_feedback::<Waycore>(dh, &feedback);
        }
        None => {
            tracing::warn!("no render node found; linux-dmabuf falls back to v3 (no feedback)");
            dmabuf.create_global::<Waycore>(dh, formats);
        }
    }
}

/// Tries to import a client's dmabuf into the renderer. A failure is reported
/// to the client (which can then fall back to another buffer type).
pub fn import_dmabuf<R: ImportDma>(renderer: &mut R, dmabuf: &Dmabuf) -> bool {
    match renderer.import_dmabuf(dmabuf, None) {
        Ok(_) => true,
        Err(err) => {
            tracing::debug!(?err, "dmabuf import failed");
            false
        }
    }
}
