//! Backends connect Proxima to a screen and input devices.
//!
//! - [`winit`]: runs Proxima as a window inside your current desktop. Used for
//!   development until M4.
//! - `udev` (M4): real hardware through DRM/KMS, libinput and libseat.

pub mod winit;

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        egl::EGLDevice,
        renderer::{ImportDma, gles::GlesRenderer},
    },
    desktop::{Space, Window},
    reexports::wayland_server::DisplayHandle,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::Proxima;

/// The active backend. Chosen at startup; lives in [`Proxima`].
pub enum Backend {
    Winit(winit::WinitData),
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
        }
    }

    /// Whether Proxima runs inside another desktop (affects the Mod key and
    /// what the session environment may be exported to).
    pub fn is_nested(&self) -> bool {
        match self {
            Self::Winit(_) => true,
        }
    }

    /// The renderer that imports client buffers.
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Self::Winit(data) => data.backend.renderer(),
        }
    }

    /// Asks for a new frame to be drawn as soon as the display is ready.
    pub fn schedule_render(&mut self) {
        match self {
            Self::Winit(data) => data.backend.window().request_redraw(),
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
