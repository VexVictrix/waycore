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

use std::{collections::HashMap, time::Duration};

use anyhow::Context as _;
use smithay::{
    backend::{
        allocator::format::FormatSet,
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode,
            compositor::FrameFlags,
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        egl::{EGLContext, EGLDevice, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            ImportDma,
            gles::{GlesRenderer, GlesTexture},
        },
        session::{
            Event as SessionEvent, Session,
            libseat::{LibSeatSession, LibSeatSessionNotifier},
        },
        udev::{UdevBackend, UdevEvent, all_gpus, primary_gpu},
    },
    desktop::utils::OutputPresentationFeedback,
    input::keyboard::LedState,
    output::{Mode as WlMode, Output, PhysicalProperties},
    reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    reexports::{
        calloop::{
            EventLoop,
            timer::{TimeoutAction, Timer},
        },
        drm::{
            Device as _,
            control::{ModeTypeFlags, connector, crtc},
        },
        input::{self, DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_server::backend::GlobalId,
    },
    utils::{DeviceFd, Monotonic, Scale},
    wayland::presentation::Refresh,
};
use smithay_drm_extras::{
    display_info,
    drm_scanner::{DrmScanEvent, DrmScanner},
};

use crate::{
    Waycore,
    backend::Backend,
    plugins::output_id,
    render::{
        CLEAR_COLOR, WaycoreRenderElement, cursor_elements, presentation_feedback, save_screenshot,
        space_elements,
    },
};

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
    input_devices: Vec<input::Device>,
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

/// Finds plugged-in and unplugged monitors and lights up or drops them.
fn scan_connectors(state: &mut Waycore) {
    let Backend::Udev(data) = &mut state.backend else {
        return;
    };
    let gpu = &mut data.gpu;
    let events = match gpu.scanner.scan_connectors(gpu.manager.device()) {
        Ok(events) => events,
        Err(err) => {
            tracing::warn!(%err, "couldn't scan monitors");
            return;
        }
    };
    let mut added = Vec::new();
    for event in events {
        match event {
            DrmScanEvent::Connected {
                connector,
                crtc: Some(crtc),
            } => added.extend(connector_connected(state, connector, crtc)),
            DrmScanEvent::Disconnected { crtc: Some(crtc), .. } => connector_disconnected(state, crtc),
            DrmScanEvent::Connected {
                connector,
                crtc: None,
            } => tracing::warn!(
                connector = ?connector.handle(),
                "monitor connected, but no free CRTC to drive it"
            ),
            _ => {}
        }
    }
    state.apply_output_layout();
    for output in &added {
        if let Some(info) = state
            .output_infos()
            .into_iter()
            .find(|o| o.id == output_id(output))
        {
            state
                .plugins
                .queue_event(waycore_plugin_api::Event::OutputAdded { output: info });
        }
    }
}

/// The name a connector goes by in config and IPC, e.g. `DP-1`.
fn connector_name(connector: &connector::Info) -> String {
    format!("{}-{}", connector.interface().as_str(), connector.interface_id())
}

/// Picks a mode: the one in config if the monitor has it, else its preferred one.
fn pick_mode(
    modes: &[smithay::reexports::drm::control::Mode],
    wanted: Option<waycore_config::ModeSpec>,
) -> Option<smithay::reexports::drm::control::Mode> {
    if let Some(spec) = wanted {
        let refresh_hz =
            |m: &smithay::reexports::drm::control::Mode| f64::from(WlMode::from(*m).refresh) / 1000.0;
        let best = modes
            .iter()
            .filter(|m| {
                let (w, h) = m.size();
                i32::from(w) == spec.width && i32::from(h) == spec.height
            })
            .min_by(|a, b| {
                // Closest refresh rate; without one, the highest.
                let key = |m| match spec.refresh {
                    Some(hz) => (refresh_hz(m) - hz).abs(),
                    None => -refresh_hz(m),
                };
                key(a).total_cmp(&key(b))
            });
        match best {
            Some(mode) => return Some(*mode),
            None => tracing::warn!(?spec, "the monitor has no such mode; using its preferred one"),
        }
    }
    modes
        .iter()
        .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| modes.first())
        .copied()
}

/// Lights up a newly connected monitor. Returns its `Output`.
fn connector_connected(
    state: &mut Waycore,
    connector: connector::Info,
    crtc: crtc::Handle,
) -> Option<Output> {
    let name = connector_name(&connector);
    let wanted = state
        .output_settings(&name)
        .mode
        .as_deref()
        .and_then(waycore_config::ModeSpec::parse);
    let Waycore {
        backend,
        display_handle,
        space,
        ..
    } = state;
    let Backend::Udev(data) = backend else { return None };
    let gpu = &mut data.gpu;
    let device = gpu.manager.device();

    let Some(drm_mode) = pick_mode(connector.modes(), wanted) else {
        tracing::warn!(%name, "monitor reports no modes; skipped");
        return None;
    };
    let info = display_info::for_connector(device, connector.handle());
    let make = info
        .as_ref()
        .and_then(|i| i.make())
        .unwrap_or_else(|| "Unknown".into());
    let model = info
        .as_ref()
        .and_then(|i| i.model())
        .unwrap_or_else(|| "Unknown".into());
    let serial_number = info
        .as_ref()
        .and_then(|i| i.serial())
        .unwrap_or_else(|| "Unknown".into());
    let (mm_w, mm_h) = connector.size().unwrap_or((0, 0));

    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (mm_w as i32, mm_h as i32).into(),
            subpixel: connector.subpixel().into(),
            make: make.clone(),
            model: model.clone(),
            serial_number,
        },
    );
    if let Some(preferred) = pick_mode(connector.modes(), None) {
        output.set_preferred(WlMode::from(preferred));
    }
    output.change_current_state(Some(WlMode::from(drm_mode)), None, None, None);

    let mut planes = match device.planes(&crtc) {
        Ok(planes) => planes,
        Err(err) => {
            tracing::warn!(%name, %err, "couldn't query the monitor's planes");
            return None;
        }
    };
    // Overlay planes are known to break on NVIDIA's driver (anvil does the same).
    let is_nvidia = device
        .get_driver()
        .map(|d| d.name().to_string_lossy().to_lowercase().contains("nvidia"))
        .unwrap_or(false);
    if is_nvidia {
        planes.overlay.clear();
    }

    let drm_output = match gpu
        .manager
        .lock()
        .initialize_output::<_, WaycoreRenderElement<GlesRenderer>>(
            crtc,
            drm_mode,
            &[connector.handle()],
            &output,
            Some(planes),
            &mut gpu.renderer,
            &Elements::default(),
        ) {
        Ok(drm_output) => drm_output,
        Err(err) => {
            tracing::warn!(%name, ?err, "couldn't light up the monitor");
            return None;
        }
    };

    let global = output.create_global::<Waycore>(display_handle);
    space.map_output(&output, (0, 0));
    tracing::info!(%name, %make, %model, mode = ?WlMode::from(drm_mode), "monitor connected");
    gpu.surfaces.insert(
        crtc,
        OutputSurface {
            output: output.clone(),
            global,
            drm_output,
            connector,
            frame_pending: false,
            redraw_needed: true,
        },
    );
    state.queue_redraw();
    Some(output)
}

fn connector_disconnected(state: &mut Waycore, crtc: crtc::Handle) {
    let Backend::Udev(data) = &mut state.backend else {
        return;
    };
    let Some(surface) = data.gpu.surfaces.remove(&crtc) else {
        return;
    };
    tracing::info!(name = surface.output.name(), "monitor disconnected");
    state.close_layers_on(&surface.output);
    surface.output.leave_all();
    state.space.unmap_output(&surface.output);
    state.display_handle.remove_global::<Waycore>(surface.global);
    state
        .plugins
        .queue_event(waycore_plugin_api::Event::OutputRemoved {
            id: output_id(&surface.output),
        });
    state.queue_redraw();
}

/// Draws every monitor that needs it (see the frame pacing note above).
pub fn render_all(state: &mut Waycore) {
    let Backend::Udev(data) = &state.backend else {
        return;
    };
    let crtcs: Vec<crtc::Handle> = data.gpu.surfaces.keys().copied().collect();
    for crtc in crtcs {
        render_surface(state, crtc);
    }
}

fn render_surface(state: &mut Waycore, crtc: crtc::Handle) {
    let Waycore {
        backend,
        space,
        windows,
        seat,
        cursor,
        cursor_status,
        start_time,
        screenshot_requests,
        ipc,
        ..
    } = state;
    let Backend::Udev(data) = backend else { return };
    if !data.active {
        return;
    }
    let gpu = &mut data.gpu;
    let Some(surface) = gpu.surfaces.get_mut(&crtc) else {
        return;
    };
    surface.redraw_needed = true;
    if surface.frame_pending {
        // Drawn at this monitor's next vblank.
        return;
    }
    surface.redraw_needed = false;

    let output = surface.output.clone();
    let Some(geometry) = space.output_geometry(&output) else {
        return;
    };
    let scale = Scale::from(output.current_scale().fractional_scale());
    // The cursor in this monitor's own coordinates, if it's on this monitor.
    let pointer = seat
        .get_pointer()
        .map(|p| p.current_location())
        .filter(|p| geometry.to_f64().contains(*p))
        .map(|p| p - geometry.loc.to_f64());
    let mut elements = cursor_elements(
        &mut gpu.renderer,
        cursor_status,
        cursor,
        pointer,
        start_time.elapsed(),
        scale,
    );
    elements.extend(space_elements(&mut gpu.renderer, space, windows, &output, scale));

    if let Some(mode) = output.current_mode() {
        let size = output.current_transform().transform_size(mode.size);
        for (client, path) in screenshot_requests.drain(..) {
            let reply =
                match save_screenshot::<_, GlesTexture>(&mut gpu.renderer, &elements, size, scale, &path) {
                    Ok(()) => waycore_ipc::Reply::Ok,
                    Err(err) => waycore_ipc::Reply::Error(format!("screenshot failed: {err:#}")),
                };
            if let Some(ipc) = ipc.as_mut() {
                ipc.reply(client, &reply);
            }
        }
    }

    let queued =
        match surface
            .drm_output
            .render_frame(&mut gpu.renderer, &elements, CLEAR_COLOR, FrameFlags::DEFAULT)
        {
            Ok(result) if !result.is_empty => {
                let feedback = presentation_feedback(&output, space, &result.states);
                match surface.drm_output.queue_frame(Some(feedback)) {
                    Ok(()) => {
                        surface.frame_pending = true;
                        true
                    }
                    Err(err) => {
                        tracing::warn!(?err, "couldn't queue a frame");
                        false
                    }
                }
            }
            Ok(_) => false,
            Err(err) => {
                tracing::warn!(?err, "couldn't render a frame");
                false
            }
        };

    if queued {
        state.send_frame_callbacks(&output);
    } else {
        // Nothing changed on screen. Clients still waiting for a frame
        // callback get it one refresh later, so a client that commits
        // without changing anything can't spin us in a tight loop.
        let refresh_mhz = output.current_mode().map(|m| m.refresh).unwrap_or(60_000).max(1);
        let delay = Duration::from_micros(1_000_000_000 / refresh_mhz as u64);
        let _ = state
            .loop_handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                state.send_frame_callbacks(&output);
                TimeoutAction::Drop
            });
    }
}

/// A monitor showed our last frame: tell its surfaces when (presentation
/// time), then draw the next one if something changed.
fn on_vblank(state: &mut Waycore, crtc: crtc::Handle, metadata: &mut Option<DrmEventMetadata>) {
    let now = state.clock.now();
    let Backend::Udev(data) = &mut state.backend else {
        return;
    };
    let Some(surface) = data.gpu.surfaces.get_mut(&crtc) else {
        return;
    };
    match surface.drm_output.frame_submitted() {
        Ok(Some(Some(mut feedback))) => {
            let refresh = surface
                .output
                .current_mode()
                .filter(|m| m.refresh > 0)
                .map(|m| Refresh::fixed(Duration::from_micros(1_000_000_000 / m.refresh as u64)))
                .unwrap_or(Refresh::Unknown);
            let seq = metadata.as_ref().map(|m| u64::from(m.sequence)).unwrap_or(0);
            // The kernel's vblank timestamp, when it gives a usable one, is
            // exact; otherwise "now" is close.
            let hw_time = metadata.as_ref().and_then(|m| match m.time {
                DrmEventTime::Monotonic(t) if !t.is_zero() => Some(t),
                _ => None,
            });
            use wp_presentation_feedback::Kind;
            match hw_time {
                Some(t) => feedback.presented::<_, Monotonic>(
                    t,
                    refresh,
                    seq,
                    Kind::Vsync | Kind::HwClock | Kind::HwCompletion,
                ),
                None => feedback.presented(now, refresh, seq, Kind::Vsync),
            }
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(?err, "frame submission failed"),
    }
    surface.frame_pending = false;
    if surface.redraw_needed {
        render_surface(state, crtc);
    }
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

    /// Caps Lock / Num Lock lights.
    pub fn set_leds(&mut self, leds: LedState) {
        for device in &mut self.input_devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(leds.into());
            }
        }
    }

    /// Switches a monitor to a mode from config, if it has it.
    pub fn set_mode(&mut self, output: &Output, spec: waycore_config::ModeSpec) {
        let gpu = &mut self.gpu;
        let Some(surface) = gpu.surfaces.values_mut().find(|s| &s.output == output) else {
            return;
        };
        let Some(mode) = pick_mode(surface.connector.modes(), Some(spec)) else {
            return;
        };
        let wl_mode = WlMode::from(mode);
        if output.current_mode() == Some(wl_mode) {
            return;
        }
        match surface
            .drm_output
            .use_mode(mode, &mut gpu.renderer, &Elements::default())
        {
            Ok(()) => {
                tracing::info!(name = output.name(), mode = ?wl_mode, "mode changed");
                output.change_current_state(Some(wl_mode), None, None, None);
                surface.redraw_needed = true;
            }
            Err(err) => tracing::warn!(name = output.name(), ?err, "couldn't change the mode"),
        }
    }

    /// Applies the touchpad and mouse settings to every input device.
    pub fn apply_input_config(&mut self, config: &waycore_config::Input) {
        for device in &mut self.input_devices {
            configure_device(device, config);
        }
    }
}

impl Waycore {
    /// A keyboard, mouse or touchpad appeared (also once per device at
    /// startup and after every VT switch back).
    fn input_device_added(&mut self, mut device: input::Device) {
        configure_device(&mut device, &self.config.input);
        let leds = self.seat.get_keyboard().map(|k| k.led_state());
        let Backend::Udev(data) = &mut self.backend else {
            return;
        };
        if let Some(leds) = leds
            && device.has_capability(DeviceCapability::Keyboard)
        {
            device.led_update(leds.into());
        }
        tracing::debug!(name = %device.name(), "input device added");
        data.input_devices.push(device);
    }
}

/// Applies touchpad or mouse settings to one device. Settings a device
/// doesn't support are skipped.
fn configure_device(device: &mut input::Device, config: &waycore_config::Input) {
    let name = device.name().to_string();
    let check = |what: &str, result: Result<(), input::DeviceConfigError>| {
        if let Err(err) = result {
            tracing::debug!(device = name, what, ?err, "input setting not supported");
        }
    };
    // libinput reports tap fingers only for touchpads.
    if device.config_tap_finger_count() > 0 {
        let t = &config.touchpad;
        check("tap", device.config_tap_set_enabled(t.tap));
        check(
            "natural_scroll",
            device.config_scroll_set_natural_scroll_enabled(t.natural_scroll),
        );
        check(
            "disable_while_typing",
            device.config_dwt_set_enabled(t.disable_while_typing),
        );
        check("accel_speed", device.config_accel_set_speed(t.accel_speed));
    } else if device.has_capability(DeviceCapability::Pointer) {
        let m = &config.mouse;
        check(
            "natural_scroll",
            device.config_scroll_set_natural_scroll_enabled(m.natural_scroll),
        );
        check("accel_speed", device.config_accel_set_speed(m.accel_speed));
    }
}
