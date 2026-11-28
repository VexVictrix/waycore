//! Backends connect Proxima to a screen and input devices.
//!
//! - [`winit`]: runs Proxima as a window inside your current desktop, for
//!   development.
//! - [`udev`]: real hardware through DRM/KMS, libinput and libseat.

pub mod udev;
pub mod winit;

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        egl::EGLDevice,
        renderer::{ImportDma, gles::GlesRenderer},
    },
    desktop::{Space, Window},
    input::keyboard::LedState,
    output::Output,
    reexports::wayland_server::DisplayHandle,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::Proxima;

/// The active backend. Chosen at startup; lives in [`Proxima`].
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
                data.output.create_global::<Proxima>(dh);
                space.map_output(&data.output, (0, 0));
                init_dmabuf_global(dh, data.backend.renderer(), dmabuf);
            }
            // Monitors get their globals as they're found (`udev::register`).
            Self::Udev(data) => init_dmabuf_global(dh, &mut data.gpu.renderer, dmabuf),
        }
    }

    /// Whether Proxima runs inside another desktop (affects the Mod key and
    /// what the session environment may be exported to).
    pub fn is_nested(&self) -> bool {
        match self {
            Self::Winit(_) => true,
            Self::Udev(_) => false,
        }
    }

    /// The renderer that imports client buffers.
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Self::Winit(data) => data.backend.renderer(),
            Self::Udev(data) => &mut data.gpu.renderer,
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
    pub fn set_output_mode(&mut self, output: &Output, spec: proxima_config::ModeSpec) {
        match self {
            Self::Winit(_) => tracing::debug!("output modes can't be set nested; resize the window instead"),
            Self::Udev(data) => data.set_mode(output, spec),
        }
    }

    /// Re-applies touchpad and mouse settings (after a config reload).
    pub fn apply_input_config(&mut self, config: &proxima_config::Input) {
        if let Self::Udev(data) = self {
            data.apply_input_config(config);
        }
    }
}

impl Proxima {
    /// Draws a new frame as soon as each display is ready.
    pub fn schedule_render(&mut self) {
        match &mut self.backend {
            Backend::Winit(data) => data.backend.window().request_redraw(),
            Backend::Udev(_) => udev::render_all(self),
        }
    }
}

/// Advertises `zwp_linux_dmabuf_v1` with the formats `renderer` can import.
///
/// A *dmabuf* is a buffer in GPU memory, shared between processes as a file
/// descriptor. GPU-drawn apps (GTK4, Firefox, games, anything using EGL or
/// Vulkan) hand us dmabufs so their frames never round-trip through CPU memory.
///
/// Version 4 of the protocol adds *feedback*: we tell clients which GPU (its
/// *render node*, e.g. `/dev/dri/renderD128`) we composite on, so they
/// allocate buffers there. Mesa's EGL needs v4. If the render node can't be
/// found we fall back to v3, which only lists formats.
fn init_dmabuf_global(dh: &DisplayHandle, renderer: &mut GlesRenderer, dmabuf: &mut DmabufState) {
    let formats = renderer.dmabuf_formats();
    let render_node = EGLDevice::device_for_display(renderer.egl_context().display())
        .ok()
        .and_then(|device| device.try_get_render_node().ok().flatten());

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
            dmabuf.create_global_with_default_feedback::<Proxima>(dh, &feedback);
        }
        None => {
            tracing::warn!("no render node found; linux-dmabuf falls back to v3 (no feedback)");
            dmabuf.create_global::<Proxima>(dh, formats);
        }
    }
}

/// Tries to import a client's dmabuf into the renderer. A failure is reported
/// to the client (which can then fall back to another buffer type).
pub fn import_dmabuf(renderer: &mut GlesRenderer, dmabuf: &Dmabuf) -> bool {
    match renderer.import_dmabuf(dmabuf, None) {
        Ok(_) => true,
        Err(err) => {
            tracing::debug!(?err, "dmabuf import failed");
            false
        }
    }
}
