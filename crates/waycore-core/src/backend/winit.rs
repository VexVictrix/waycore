//! The winit backend: Waycore as a window inside your current desktop.
//!
//! [winit](https://docs.rs/winit) is a cross-platform window library. Smithay
//! uses it to open a window on the *host* compositor (or X server) and gives
//! us an OpenGL ES renderer that draws into that window. To clients, the
//! window looks like one monitor.
//!
//! Key pieces:
//! - [`GlesRenderer`]: Smithay's OpenGL ES renderer. It composites client
//!   buffers into the window.
//! - [`Output`]: Smithay's model of a monitor (size, refresh rate, position).
//!   Here it stands for the winit window, and is advertised to clients as a
//!   `wl_output` global.
//! - [`OutputDamageTracker`]: remembers what was drawn last frame and redraws
//!   only the parts that changed ("damage").
//!
//! Frame scheduling: we draw only when something changed
//! ([`Waycore::queue_redraw`]). winit then delivers a `Redraw` event, paced
//! by the host compositor's frame callbacks, so we never draw faster than the
//! host's refresh rate.

use anyhow::Context as _;
use smithay::{
    backend::{
        allocator::format::FormatSet,
        drm::DrmNode,
        egl::EGLDevice,
        renderer::{
            ImportDma,
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexture},
        },
        winit::{self, WinitEvent, WinitEventLoop, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::EventLoop,
    reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    utils::{Scale, Transform},
    wayland::presentation::Refresh,
};
use std::time::Duration;

use crate::{
    Waycore,
    backend::Backend,
    rendering::frame::{
        CLEAR_COLOR, cursor_elements, presentation_feedback, save_screenshot, space_elements,
    },
};

/// Refresh rate we report for the window, in millihertz (60 Hz).
const REFRESH_MHZ: i32 = 60_000;

/// Everything the winit backend owns.
pub struct WinitData {
    pub backend: WinitGraphicsBackend<GlesRenderer>,
    pub output: Output,
    damage_tracker: OutputDamageTracker,
    /// False until the first frame is on screen (see [`try_render`]).
    presented_once: bool,
}

impl WinitData {
    /// The dmabuf formats the renderer can import, and the GPU's render node
    /// (found through EGL, which the GLES renderer runs on), for
    /// `zwp_linux_dmabuf_v1`.
    pub fn dmabuf_info(&mut self) -> (FormatSet, Option<DrmNode>) {
        let renderer = self.backend.renderer();
        let node = EGLDevice::device_for_display(renderer.egl_context().display())
            .ok()
            .and_then(|device| device.try_get_render_node().ok().flatten());
        (renderer.dmabuf_formats(), node)
    }
}

/// Opens the window. Register its events afterwards with [`register`].
pub fn init() -> anyhow::Result<(WinitData, WinitEventLoop)> {
    let (backend, winit_loop) = winit::init::<GlesRenderer>()
        .map_err(|err| anyhow::anyhow!("failed to open the winit window: {err}"))?;

    let mode = Mode {
        size: backend.window_size(),
        refresh: REFRESH_MHZ,
    };
    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(), // physical size in mm; unknown for a window
            subpixel: Subpixel::Unknown,
            make: "Waycore".into(),
            model: "Winit".into(),
            serial_number: "Unknown".into(),
        },
    );
    // OpenGL's origin is bottom-left, the window's is top-left, so the image
    // must be flipped. Smithay expresses that as the output's transform.
    output.change_current_state(Some(mode), Some(Transform::Flipped180), None, Some((0, 0).into()));
    output.set_preferred(mode);

    // We draw the cursor ourselves (see `cursor.rs`), so hide the host's.
    backend.window().set_cursor_visible(false);

    let damage_tracker = OutputDamageTracker::from_output(&output);
    tracing::info!(size = ?mode.size, "winit window opened");

    let data = WinitData {
        backend,
        output,
        damage_tracker,
        presented_once: false,
    };
    Ok((data, winit_loop))
}

/// Feeds the window's events (resize, input, redraw, close) into the event loop.
pub fn register(
    event_loop: &mut EventLoop<'static, Waycore>,
    winit_loop: WinitEventLoop,
) -> anyhow::Result<()> {
    event_loop
        .handle()
        .insert_source(winit_loop, |event, _, state| match event {
            WinitEvent::Resized { size, .. } => {
                tracing::debug!(?size, "winit window resized");
                let Backend::Winit(data) = &mut state.backend else {
                    return;
                };
                let mode = Mode {
                    size,
                    refresh: REFRESH_MHZ,
                };
                data.output.change_current_state(Some(mode), None, None, None);
                data.output.set_preferred(mode);
                // The usable area changed: place outputs and windows again.
                state.apply_output_layout();
                state.queue_redraw();
            }
            WinitEvent::Redraw => render(state),
            WinitEvent::Input(event) => state.process_input_event(event),
            WinitEvent::CloseRequested => state.quit(),
            WinitEvent::Focus(_) => {}
        })
        .map_err(|err| anyhow::anyhow!("failed to register the winit event source: {err}"))?;
    Ok(())
}

/// Draws one frame and sends frame callbacks.
fn render(state: &mut Waycore) {
    if let Err(err) = try_render(state) {
        tracing::error!(?err, "failed to render a frame");
    }
    let Backend::Winit(data) = &state.backend else {
        return;
    };
    let output = data.output.clone();
    // Even when nothing changed on screen, clients waiting for a frame
    // callback must get one, or they would stop drawing.
    state.send_frame_callbacks(&output);
}

fn try_render(state: &mut Waycore) -> anyhow::Result<()> {
    // Split the state into the separate fields we need, so the borrow checker
    // can see they don't overlap.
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
    let Backend::Winit(data) = backend else {
        return Ok(());
    };

    // Buffer age: how many frames old the back buffer's contents are. Lets the
    // damage tracker skip pixels that are still correct. 0 means "unknown,
    // redraw everything". Before the first frame the EGL surface has never been
    // drawn to and some drivers (NVIDIA) report an error if we ask, so we don't.
    //
    // Known issue: on NVIDIA the query sometimes fails with EGL_BAD_SURFACE
    // around frames that contain client dmabufs (Smithay logs it as an ERROR).
    // Harmless: we get `None`, use 0, and redraw that frame in full.
    let age = if data.presented_once {
        data.backend.buffer_age().unwrap_or(0)
    } else {
        0
    };
    let scale = Scale::from(data.output.current_scale().fractional_scale());
    let pointer_location = seat.get_pointer().map(|p| p.current_location());

    // Front to back: the cursor first, then the windows. Building the list
    // needs the renderer (to import textures) but not the window surface.
    let (elements, cursor_count) = {
        let renderer = data.backend.renderer();
        let mut elements = cursor_elements(
            renderer,
            cursor_status,
            cursor,
            pointer_location,
            start_time.elapsed(),
            scale,
        );
        let cursor_count = elements.len();
        elements.extend(space_elements(renderer, space, windows, &data.output, scale));
        (elements, cursor_count)
    };

    // `waycorectl screenshot`: drawn offscreen, never read back from the
    // window surface (on NVIDIA that breaks the surface).
    let size = data.backend.window_size();
    for (client, path) in screenshot_requests.drain(..) {
        let reply =
            match save_screenshot::<_, GlesTexture>(data.backend.renderer(), &elements, size, scale, &path) {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "screenshot saved");
                    waycore_ipc::Reply::Ok
                }
                Err(err) => waycore_ipc::Reply::Error(format!("screenshot failed: {err:#}")),
            };
        if let Some(ipc) = ipc.as_mut() {
            ipc.reply(client, &reply);
        }
    }

    crate::protocols::handlers::screencopy::process(
        &data.output,
        screencopy_requests,
        data.backend.renderer(),
        &elements,
        cursor_count,
        size,
        scale,
        clock.now().into(),
    );

    let damage = {
        let (renderer, mut framebuffer) = data.backend.bind().context("failed to bind the window buffer")?;
        let result = data
            .damage_tracker
            .render_output(renderer, &mut framebuffer, age, &elements, CLEAR_COLOR)
            .context("failed to render the output")?;
        (result.damage.cloned(), result.states)
    };
    let (damage, states) = damage;

    // Only swap buffers when something changed. `None` damage means the frame
    // is identical to the last one.
    if let Some(damage) = damage {
        data.backend
            .submit(Some(&damage))
            .context("failed to present the frame")?;
        data.presented_once = true;
        // Nested, the host compositor decides when the frame is really
        // shown; "now, at our nominal refresh" is the best estimate.
        let refresh = Duration::from_micros(1_000_000_000 / REFRESH_MHZ as u64);
        presentation_feedback(&data.output, space, &states).presented(
            clock.now(),
            Refresh::fixed(refresh),
            0,
            wp_presentation_feedback::Kind::Vsync,
        );
        tracing::trace!(age, rects = damage.len(), "frame presented");
    }
    Ok(())
}
