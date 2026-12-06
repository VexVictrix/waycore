//! Open the primary GPU and seat, register device events and handle VT switches.

use std::collections::HashMap;

use anyhow::Context as _;
use smithay::{
    backend::{
        allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, exporter::gbm::GbmFramebufferExporter,
            output::DrmOutputManager,
        },
        egl::{EGLContext, EGLDevice, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::gles::GlesRenderer,
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu},
    },
    reexports::{calloop::EventLoop, input::Libinput, rustix::fs::OFlags},
    utils::DeviceFd,
};
use smithay_drm_extras::drm_scanner::DrmScanner;

use crate::{Waycore, backend::Backend};

use super::{COLOR_FORMATS, Gpu, Sources, UdevData, outputs::scan_connectors, rendering::on_vblank};

/// Opens the seat session and the primary GPU. Fails with a readable message
/// when that isn't possible (no logind/seatd, not on a VT, another
/// compositor holding the GPU).
pub fn init() -> anyhow::Result<(UdevData, Sources)> {
    let (session, session_notifier) = LibSeatSession::new().map_err(|err| {
        anyhow::anyhow!(
            "couldn't open a seat session ({err}). Run Waycore from a TTY or a login manager, \
             with logind or seatd running. To run inside your desktop, use --backend winit."
        )
    })?;
    let seat = session.seat();
    tracing::info!(%seat, "seat session opened");

    let path = primary_gpu(&seat)
        .ok()
        .flatten()
        .or_else(|| all_gpus(&seat).ok()?.into_iter().next())
        .context("no GPU found")?;
    let node =
        DrmNode::from_path(&path).with_context(|| format!("{} is not a DRM device", path.display()))?;
    tracing::info!(path = %path.display(), "using GPU");

    let mut session_for_open = session.clone();
    let fd = session_for_open
        .open(
            &path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )
        .with_context(|| format!("couldn't open {}", path.display()))?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (drm, drm_notifier) = DrmDevice::new(fd.clone(), true).context("couldn't set up the DRM device")?;
    let gbm = GbmDevice::new(fd).context("couldn't set up GBM")?;

    // SAFETY: the GBM device outlives the display (both live in `Gpu`).
    let display = unsafe { EGLDisplay::new(gbm.clone()) }.context("couldn't create an EGL display")?;
    let render_node = EGLDevice::device_for_display(&display)
        .ok()
        .and_then(|device| device.try_get_render_node().ok().flatten());
    let context = EGLContext::new(&display).context("couldn't create an EGL context")?;
    // SAFETY: the context is current only on this thread.
    let renderer = unsafe { GlesRenderer::new(context) }.context("couldn't create the GLES renderer")?;

    let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
    let exporter = GbmFramebufferExporter::new(gbm.clone(), render_node.into());
    let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
    let manager = DrmOutputManager::new(
        drm,
        allocator,
        exporter,
        Some(gbm),
        COLOR_FORMATS.iter().copied(),
        render_formats,
    );

    let udev = UdevBackend::new(&seat).context("couldn't watch udev")?;
    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput
        .udev_assign_seat(&seat)
        .map_err(|()| anyhow::anyhow!("libinput couldn't take seat {seat}"))?;
    let libinput_backend = LibinputInputBackend::new(libinput.clone());

    let data = UdevData {
        session,
        libinput,
        gpu: Gpu {
            node,
            render_node,
            renderer,
            manager,
            scanner: DrmScanner::new(),
            surfaces: HashMap::new(),
        },
        input_devices: Vec::new(),
        active: true,
    };
    let sources = Sources {
        session: session_notifier,
        udev,
        libinput: libinput_backend,
        drm: drm_notifier,
    };
    Ok((data, sources))
}

/// Wires the backend's event sources into the loop and lights up the
/// monitors that are already connected.
pub fn register(
    event_loop: &mut EventLoop<'static, Waycore>,
    sources: Sources,
    state: &mut Waycore,
) -> anyhow::Result<()> {
    let handle = event_loop.handle();

    handle
        .insert_source(sources.libinput, |event, _, state| {
            match &event {
                InputEvent::DeviceAdded { device } => state.input_device_added(device.clone()),
                InputEvent::DeviceRemoved { device } => {
                    if let Backend::Udev(data) = &mut state.backend {
                        data.input_devices.retain(|d| d != device);
                    }
                }
                _ => {}
            }
            state.process_input_event(event);
        })
        .map_err(insert_err)?;

    handle
        .insert_source(sources.session, |event, _, state| match event {
            SessionEvent::PauseSession => pause(state),
            SessionEvent::ActivateSession => activate(state),
        })
        .map_err(insert_err)?;

    handle
        .insert_source(sources.drm, |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => on_vblank(state, crtc, metadata),
            DrmEvent::Error(error) => tracing::error!(?error, "DRM error"),
        })
        .map_err(insert_err)?;

    handle
        .insert_source(sources.udev, |event, _, state| {
            let Backend::Udev(data) = &state.backend else {
                return;
            };
            let primary = data.gpu.node.dev_id();
            match event {
                // A monitor was plugged in or out of our GPU.
                UdevEvent::Changed { device_id } if device_id == primary => scan_connectors(state),
                UdevEvent::Removed { device_id } if device_id == primary => {
                    tracing::error!("the GPU went away; monitors stay dark until Waycore restarts");
                }
                UdevEvent::Added { device_id, path } => tracing::info!(
                    device_id,
                    path = %path.display(),
                    "another GPU appeared; only the primary GPU drives monitors for now"
                ),
                _ => {}
            }
        })
        .map_err(insert_err)?;

    scan_connectors(state);
    Ok(())
}

fn insert_err<T>(e: smithay::reexports::calloop::InsertError<T>) -> anyhow::Error {
    anyhow::anyhow!("couldn't register an event source: {}", e.error)
}

/// Another VT took over: stop touching the devices.
fn pause(state: &mut Waycore) {
    let Backend::Udev(data) = &mut state.backend else {
        return;
    };
    tracing::info!("session paused (switched to another VT)");
    data.active = false;
    data.libinput.suspend();
    data.gpu.manager.pause();
}

/// We're back on our VT: take the devices again and redraw everything.
fn activate(state: &mut Waycore) {
    let Backend::Udev(data) = &mut state.backend else {
        return;
    };
    tracing::info!("session resumed");
    if let Err(err) = data.libinput.resume() {
        tracing::error!(?err, "couldn't resume input devices");
    }
    // `false`: keep the monitors' current state instead of switching them
    // off first, which avoids a flicker. Smithay resets them if needed.
    if let Err(err) = data.gpu.manager.lock().activate(false) {
        tracing::error!(%err, "couldn't take the GPU back");
    }
    data.active = true;
    for surface in data.gpu.surfaces.values_mut() {
        // Vblanks queued before the switch never arrive.
        surface.frame_pending = false;
        surface.redraw_needed = true;
    }
    // The config may have changed while we were away.
    scan_connectors(state);
    state.queue_redraw();
}

impl UdevData {
    /// Switches to another VT (Ctrl+Alt+F1 ... F12).
    pub fn change_vt(&mut self, vt: i32) {
        tracing::info!(vt, "switching VT");
        if let Err(err) = self.session.change_vt(vt) {
            tracing::warn!(?err, vt, "couldn't switch VT");
        }
    }
}
