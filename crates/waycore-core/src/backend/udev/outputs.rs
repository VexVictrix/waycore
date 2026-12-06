//! Connector discovery, monitor setup and mode selection.

use smithay::{
    backend::renderer::gles::GlesRenderer,
    output::{Mode as WlMode, Output, PhysicalProperties},
    reexports::drm::{
        Device as _,
        control::{ModeTypeFlags, connector, crtc},
    },
};
use smithay_drm_extras::{display_info, drm_scanner::DrmScanEvent};

use crate::{
    Waycore, backend::Backend, integration::plugins::output_id, rendering::frame::WaycoreRenderElement,
};

use super::{Elements, OutputSurface, UdevData};

/// Finds plugged-in and unplugged monitors and lights up or drops them.
pub(super) fn scan_connectors(state: &mut Waycore) {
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
                .queue_event(waycore_api::Event::OutputAdded { output: info });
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
    wanted: Option<crate::config::ModeSpec>,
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
        .and_then(crate::config::ModeSpec::parse);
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
    state.screencopy_requests.retain(|request| {
        if request.output == surface.output {
            request.frame.failed();
            false
        } else {
            true
        }
    });
    state.space.unmap_output(&surface.output);
    state.display_handle.remove_global::<Waycore>(surface.global);
    state.plugins.queue_event(waycore_api::Event::OutputRemoved {
        id: output_id(&surface.output),
    });
    state.queue_redraw();
}

impl UdevData {
    /// Switches a monitor to a mode from config, if it has it.
    pub fn set_mode(&mut self, output: &Output, spec: crate::config::ModeSpec) {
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
}
