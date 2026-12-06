//! Hardware frame rendering, pacing and presentation feedback.

use std::time::Duration;

use smithay::{
    backend::{
        drm::{DrmEventMetadata, DrmEventTime, compositor::FrameFlags},
        renderer::gles::GlesTexture,
    },
    reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        drm::control::crtc,
    },
    utils::{Monotonic, Scale},
    wayland::presentation::Refresh,
};

use crate::{
    Waycore,
    backend::Backend,
    rendering::frame::{
        CLEAR_COLOR, cursor_elements, presentation_feedback, save_screenshot, space_elements,
    },
};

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
        screencopy_requests,
        ipc,
        clock,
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
    let cursor_count = elements.len();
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

    if let Some(mode) = output.current_mode() {
        let size = output.current_transform().transform_size(mode.size);
        crate::protocols::handlers::screencopy::process(
            &output,
            screencopy_requests,
            &mut gpu.renderer,
            &elements,
            cursor_count,
            size,
            scale,
            clock.now().into(),
        );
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
pub(super) fn on_vblank(state: &mut Waycore, crtc: crtc::Handle, metadata: &mut Option<DrmEventMetadata>) {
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
