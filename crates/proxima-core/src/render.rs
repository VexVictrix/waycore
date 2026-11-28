//! Render elements and per-frame helpers shared by all backends.
//!
//! A *render element* is one thing to draw: a client surface, a texture, a
//! solid rectangle. Each frame, the backend collects elements front to back
//! and hands them to Smithay, which works out which pixels changed (damage)
//! and draws only those.
//!
//! Order on screen (DESIGN.md section 4, "Rendering"), front to back:
//! the cursor, then windows from the `Space`, top window first, each as its
//! popups, its surfaces, then its server-side frame. Building the list per
//! window (rather than all windows, then all frames) keeps a lower window's
//! title bar from being drawn over a higher window. Layer-shell joins in M6.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use proxima_plugin_api::WindowId;
use smithay::{
    backend::renderer::{
        ImportAll, ImportMem,
        element::{
            AsRenderElements, Kind,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
        },
        gles::GlesRenderer,
    },
    desktop::{Space, Window, utils::send_frames_surface_tree},
    input::pointer::{CursorImageAttributes, CursorImageStatus},
    output::Output,
    render_elements,
    utils::IsAlive,
    utils::{Logical, Physical, Point, Scale},
    wayland::compositor,
};

use crate::{
    Proxima,
    cursor::Cursor,
    state::{WindowMeta, window_id},
};

/// Background colour (RGBA, 0.0 to 1.0): a deep purple.
pub const CLEAR_COLOR: [f32; 4] = [0.18, 0.11, 0.30, 1.0];

render_elements! {
    /// Everything Proxima draws.
    pub ProximaRenderElement<R> where R: ImportAll + ImportMem;
    /// A client surface: window contents, popups, a client's cursor.
    Surface = WaylandSurfaceRenderElement<R>,
    /// CPU-drawn images: the xcursor theme image, decoration strips.
    Memory = MemoryRenderBufferRenderElement<R>,
}

/// The windows (with popups and decorations) to draw on `output`, front to back.
pub fn space_elements(
    renderer: &mut GlesRenderer,
    space: &Space<Window>,
    windows: &HashMap<WindowId, WindowMeta>,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<ProximaRenderElement<GlesRenderer>> {
    let output_loc = space.output_geometry(output).map(|g| g.loc).unwrap_or_default();
    let mut elements = Vec::new();
    for window in space.elements().rev() {
        let Some(loc) = space.element_location(window) else {
            continue;
        };
        // A window's buffer can be bigger than its geometry (client-side
        // shadows); the geometry's offset says where the visible part starts.
        let render_loc = (loc - window.geometry().loc - output_loc).to_physical_precise_round(scale);
        elements.extend(
            window.render_elements::<ProximaRenderElement<GlesRenderer>>(renderer, render_loc, scale, 1.0),
        );

        let Some(deco) = window_id(window)
            .and_then(|id| windows.get(&id))
            .and_then(|m| m.decoration.as_ref())
        else {
            continue;
        };
        let insets = deco.layout.insets;
        let frame_origin = loc - Point::from((insets.left, insets.top)) - output_loc;
        for (offset, buffer) in &deco.strips {
            let pos: Point<i32, Physical> = (frame_origin + *offset).to_physical_precise_round(scale);
            match MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                pos.to_f64(),
                buffer,
                None,
                None,
                None,
                Kind::Unspecified,
            ) {
                Ok(element) => elements.push(ProximaRenderElement::Memory(element)),
                Err(err) => tracing::warn!(?err, "failed to upload a decoration"),
            }
        }
    }
    elements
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
) -> Vec<ProximaRenderElement<GlesRenderer>> {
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
                Ok(element) => vec![ProximaRenderElement::Memory(element)],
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
        let first = self.space.outputs().next() == Some(output);
        for window in self.space.elements() {
            // Only windows on this monitor: with several monitors, a window
            // would otherwise get callbacks at the sum of their refresh rates.
            // Windows on no monitor at all get theirs from the first one.
            let outputs = self.space.outputs_for_element(window);
            if outputs.contains(output) || (outputs.is_empty() && first) {
                window.send_frame(output, time, throttle, |_, _| Some(output.clone()));
            }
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

/// Draws `elements` into an offscreen texture and saves it as a PNG (for
/// `proximactl screenshot`). `size` is the output size in pixels.
pub fn save_screenshot(
    renderer: &mut GlesRenderer,
    elements: &[ProximaRenderElement<GlesRenderer>],
    size: smithay::utils::Size<i32, Physical>,
    scale: Scale<f64>,
    path: &std::path::Path,
) -> anyhow::Result<()> {
    use smithay::backend::{
        allocator::Fourcc,
        renderer::{
            Bind, ExportMem, Offscreen, TextureMapping, damage::OutputDamageTracker, gles::GlesTexture,
        },
    };
    use smithay::utils::{Rectangle, Transform};

    let mut texture: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())?;
    let mut framebuffer = renderer.bind(&mut texture)?;
    // A fresh tracker with age 0 draws every pixel.
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
    tracker
        .render_output(renderer, &mut framebuffer, 0, elements, CLEAR_COLOR)
        .map_err(|err| anyhow::anyhow!("render failed: {err:?}"))?;

    let mapping = renderer.copy_framebuffer(
        &framebuffer,
        Rectangle::from_size((size.w, size.h).into()),
        Fourcc::Abgr8888,
    )?;
    let flipped = mapping.flipped();
    let pixels = renderer.map_texture(&mapping)?;
    let stride = size.w as usize * 4;
    let mut rows: Vec<&[u8]> = pixels.chunks_exact(stride).take(size.h as usize).collect();
    // OpenGL textures start at the bottom row; `flipped` says the mapping
    // already turned that around.
    if !flipped {
        rows.reverse();
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, size.w as u32, size.h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rows.concat())?;
    Ok(())
}
