//! Render elements and per-frame helpers shared by all backends.
//!
//! A *render element* is one thing to draw: a client surface, a texture, a
//! solid rectangle. Each frame, the backend collects elements front to back
//! and hands them to Smithay, which works out which pixels changed (damage)
//! and draws only those.
//!
//! Order on screen (DESIGN.md section 4, "Rendering"), front to back:
//! the cursor, then windows from the `Space` (each with its popups).
//! Layer-shell surfaces and decorations join in M3 and M6.

use std::{sync::Mutex, time::Duration};

use smithay::{
    backend::renderer::{
        ImportAll, ImportMem,
        element::{
            Kind,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
        },
        gles::GlesRenderer,
    },
    desktop::utils::send_frames_surface_tree,
    input::pointer::{CursorImageAttributes, CursorImageStatus},
    output::Output,
    render_elements,
    utils::IsAlive,
    utils::{Logical, Point, Scale},
    wayland::compositor,
};

use crate::{Proxima, cursor::Cursor};

/// Background colour (RGBA, 0.0 to 1.0): a deep purple.
pub const CLEAR_COLOR: [f32; 4] = [0.18, 0.11, 0.30, 1.0];

render_elements! {
    /// Everything the cursor can be drawn as.
    pub CursorRenderElement<R> where R: ImportAll + ImportMem;
    /// A client's own cursor surface.
    Surface = WaylandSurfaceRenderElement<R>,
    /// The xcursor theme image.
    Memory = MemoryRenderBufferRenderElement<R>,
}

/// The cursor's render elements for this frame.
///
/// Takes the individual fields rather than `&mut Proxima` so the backend can
/// call it while it also holds its renderer.
pub fn cursor_elements(
    renderer: &mut GlesRenderer,
    status: &mut CursorImageStatus,
    cursor: &Cursor,
    pointer_location: Option<Point<f64, Logical>>,
    time: Duration,
    scale: Scale<f64>,
) -> Vec<CursorRenderElement<GlesRenderer>> {
    // A client cursor surface can be destroyed at any time; fall back then.
    if let CursorImageStatus::Surface(surface) = status
        && !surface.alive()
    {
        *status = CursorImageStatus::default_named();
    }
    let Some(position) = pointer_location else {
        return Vec::new();
    };

    match status {
        CursorImageStatus::Hidden => Vec::new(),
        CursorImageStatus::Surface(surface) => {
            let hotspot = compositor::with_states(surface, |states| {
                states
                    .data_map
                    .get::<Mutex<CursorImageAttributes>>()
                    .and_then(|attrs| attrs.lock().ok().map(|a| a.hotspot))
                    .unwrap_or_default()
            });
            let location = to_physical(position, hotspot, scale);
            render_elements_from_surface_tree(renderer, surface, location, scale, 1.0, Kind::Cursor)
        }
        CursorImageStatus::Named(_) => {
            let frame = cursor.frame(time);
            let location = to_physical(position, frame.hotspot, scale);
            match MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                location.to_f64(),
                &frame.buffer,
                None,
                None,
                None,
                Kind::Cursor,
            ) {
                Ok(element) => vec![CursorRenderElement::Memory(element)],
                Err(err) => {
                    tracing::warn!(?err, "failed to upload the cursor image");
                    Vec::new()
                }
            }
        }
    }
}

impl Proxima {
    /// Tells every visible client it may draw its next frame.
    ///
    /// Clients wait for this `wl_surface.frame` callback before drawing again,
    /// which keeps them from rendering faster than the screen refreshes.
    pub fn send_frame_callbacks(&self, output: &Output) {
        let time = self.start_time.elapsed();
        // Off-screen surfaces get at most one callback per second.
        let throttle = Some(Duration::from_secs(1));
        for window in self.space.elements() {
            window.send_frame(output, time, throttle, |_, _| Some(output.clone()));
        }
        if let CursorImageStatus::Surface(surface) = &self.cursor_status {
            send_frames_surface_tree(surface, output, time, throttle, |_, _| Some(output.clone()));
        }
    }
}

/// Where to draw an image so its hotspot lands on `position`.
fn to_physical(
    position: Point<f64, Logical>,
    hotspot: Point<i32, Logical>,
    scale: Scale<f64>,
) -> Point<i32, smithay::utils::Physical> {
    (position - hotspot.to_f64()).to_physical(scale).to_i32_round()
}
