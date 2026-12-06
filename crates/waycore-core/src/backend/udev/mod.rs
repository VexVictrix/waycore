//! The udev backend: Waycore on real hardware, driving monitors directly.
//!
//! Some words this module uses:
//! - **Seat session (libseat).** A normal user may not open GPUs and input
//!   devices. logind or seatd may: libseat asks them to open devices for us,
//!   and tells us when we lose them (you switched to another VT) and get
//!   them back. That is "pause" and "activate".
//! - **udev.** The kernel's device registry. Tells us which GPUs exist and
//!   when a monitor is plugged in or out ("changed").
//! - **DRM/KMS.** The kernel's display API. A *connector* is a monitor port
//!   (`DP-1`, `HDMI-A-1`); a *CRTC* is the scan-out engine that reads a
//!   buffer and sends it to a connector, once per refresh (*vblank*); a
//!   *mode* is resolution plus refresh rate.
//! - **GBM.** Allocates buffers on the GPU that KMS can scan out.
//! - **EGL/GLES.** Smithay's `GlesRenderer` draws into those buffers.
//! - **DrmCompositor** (inside `DrmOutput`). Smithay's per-monitor helper:
//!   renders elements into a GBM swapchain, may put the cursor or a
//!   fullscreen window straight on a hardware plane, and flips buffers.
//! - **libinput.** Reads keyboards, mice and touchpads, and does pointer
//!   acceleration, tap-to-click and so on.
//!
//! **Frame pacing.** Like the winit backend, we draw only when something
//! changed. A monitor with a frame queued waits for that frame's vblank
//! before drawing the next one, so we never draw faster than it refreshes.
//!
//! **One GPU.** Monitors are driven only by the primary GPU (the one the
//! firmware booted on). Hybrid laptops whose external ports hang off a
//! second GPU need multi-GPU support, which is post-MVP.

use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::format::FormatSet,
        allocator::{Fourcc, gbm::GbmAllocator},
        drm::{
            DrmDeviceFd, DrmDeviceNotifier, DrmNode,
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        libinput::LibinputInputBackend,
        renderer::{ImportDma, gles::GlesRenderer},
        session::libseat::{LibSeatSession, LibSeatSessionNotifier},
        udev::UdevBackend,
    },
    desktop::utils::OutputPresentationFeedback,
    output::Output,
    reexports::{
        drm::control::{connector, crtc},
        input::Libinput,
        wayland_server::backend::GlobalId,
    },
};
use smithay_drm_extras::drm_scanner::DrmScanner;

use crate::rendering::frame::WaycoreRenderElement;

mod input;
mod outputs;
mod rendering;
mod session;

pub use rendering::render_all;
pub use session::{init, register};

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
/// Each queued frame carries its presentation feedback, handed back at vblank.
type FrameData = Option<OutputPresentationFeedback>;
type OutputManager = DrmOutputManager<Allocator, Exporter, FrameData, DrmDeviceFd>;
type Elements = DrmOutputRenderElements<GlesRenderer, WaycoreRenderElement<GlesRenderer>>;

/// Scan-out buffer formats, in order of preference. 8 bits per channel only
/// for now: 10-bit formats trip up some drivers and gain little without HDR.
const COLOR_FORMATS: &[Fourcc] = &[Fourcc::Argb8888, Fourcc::Abgr8888];

/// Everything the udev backend owns.
pub struct UdevData {
    pub session: LibSeatSession,
    libinput: Libinput,
    pub gpu: Gpu,
    /// Connected input devices, to re-apply settings on config reload.
    input_devices: Vec<smithay::reexports::input::Device>,
    /// False while another VT has the devices.
    active: bool,
}

/// The primary GPU and the monitors it drives.
pub struct Gpu {
    node: DrmNode,
    /// The GPU's render node, told to clients in dmabuf feedback.
    render_node: Option<DrmNode>,
    pub renderer: GlesRenderer,
    manager: OutputManager,
    scanner: DrmScanner,
    surfaces: HashMap<crtc::Handle, OutputSurface>,
}

impl Gpu {
    /// The dmabuf formats the renderer can import, and the render node, for
    /// `zwp_linux_dmabuf_v1`.
    pub fn dmabuf_info(&self) -> (FormatSet, Option<DrmNode>) {
        (self.renderer.dmabuf_formats(), self.render_node)
    }
}

/// One lit monitor.
struct OutputSurface {
    output: Output,
    global: GlobalId,
    drm_output: DrmOutput<Allocator, Exporter, FrameData, DrmDeviceFd>,
    /// The connector, for its list of modes.
    connector: connector::Info,
    /// A frame is queued and its vblank hasn't arrived yet.
    frame_pending: bool,
    /// Something changed while a frame was pending: draw again at vblank.
    redraw_needed: bool,
}

/// Event sources to register with [`register`].
pub struct Sources {
    session: LibSeatSessionNotifier,
    udev: UdevBackend,
    libinput: LibinputInputBackend,
    drm: DrmDeviceNotifier,
}
