//! Render elements and per-frame helpers shared by all backends.
//!
//! A *render element* is one thing to draw: a client surface, a texture, a
//! solid rectangle. Each frame, the backend collects elements front to back
//! and hands them to Smithay, which works out which pixels changed (damage)
//! and draws only those.
//!
//! Order on screen (DESIGN.md section 4, "Rendering"), front to back:
//! the cursor; `overlay` and `top` layer surfaces; windows from the `Space`,
//! top window first, each as its popups, its surfaces, then its server-side
//! frame; `bottom` and `background` layer surfaces. Building the list per
//! window (rather than all windows, then all frames) keeps a lower window's
//! title bar from being drawn over a higher window.
//!
//! **No graphics API here.** Everything in this file is generic over
//! [`WaycoreRenderer`]: any Smithay renderer that can import client buffers
//! and CPU images. Only the backends (`backend/winit.rs`, `backend/udev/`)
//! pick a concrete one (`GlesRenderer` today; Pixman or a wgpu renderer
//! could follow without touching the rest of the core).

use std::{collections::HashMap, sync::Mutex, time::Duration};

use smithay::{
    backend::renderer::{
        Bind, ExportMem, ImportAll, ImportMem, Offscreen, Renderer, Texture,
        element::{
            AsRenderElements, Kind, RenderElementStates, default_primary_scanout_output_compare,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
        },
    },
    desktop::{
        Space, Window, layer_map_for_output,
        utils::{
            OutputPresentationFeedback, send_frames_surface_tree,
            surface_presentation_feedback_flags_from_states, surface_primary_scanout_output,
            update_surface_primary_scanout_output,
        },
    },
    input::pointer::{CursorImageAttributes, CursorImageStatus},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    render_elements,
    utils::IsAlive,
    utils::{Logical, Physical, Point, Scale},
    wayland::{
        compositor::{self, SurfaceData},
        shell::wlr_layer::Layer,
    },
};
use waycore_api::WindowId;

use crate::{
    Waycore,
    compositor::windows::{WindowMeta, window_id},
    rendering::cursor::Cursor,
};

/// Background colour (RGBA, 0.0 to 1.0): a deep purple.
pub const CLEAR_COLOR: [f32; 4] = [0.18, 0.11, 0.30, 1.0];

/// What the core needs from a renderer: import client buffers (shm and
/// dmabuf, through [`ImportAll`]) and CPU images (cursor, decorations,
/// through [`ImportMem`]). Every Smithay renderer that can do both qualifies
/// automatically.
pub trait WaycoreRenderer: Renderer<TextureId: Clone + Send + 'static> + ImportAll + ImportMem {}

impl<R> WaycoreRenderer for R where R: Renderer<TextureId: Clone + Send + 'static> + ImportAll + ImportMem {}

render_elements! {
    /// Everything Waycore draws.
    pub WaycoreRenderElement<R> where R: ImportAll + ImportMem;
    /// A client surface: window contents, popups, a client's cursor.
    Surface = WaylandSurfaceRenderElement<R>,
    /// CPU-drawn images: the xcursor theme image, decoration strips.
    Memory = MemoryRenderBufferRenderElement<R>,
}

/// Layer surfaces (with their popups) of `output` on `layers`, front to
/// back, in the order given.
fn layer_elements<R: WaycoreRenderer>(
    renderer: &mut R,
    output: &Output,
    layers: &[Layer],
    scale: Scale<f64>,
) -> Vec<WaycoreRenderElement<R>> {
    let map = layer_map_for_output(output);
    let mut elements = Vec::new();
    for &kind in layers {
        // Later-mapped surfaces of one layer are on top.
        for layer in map.layers_on(kind).rev() {
            let Some(geo) = map.layer_geometry(layer) else {
                continue;
            };
            let loc = geo.loc.to_physical_precise_round(scale);
            elements.extend(layer.render_elements::<WaycoreRenderElement<R>>(renderer, loc, scale, 1.0));
        }
    }
    elements
}

/// Everything below the cursor on `output`, front to back: upper layer
/// surfaces, the windows (with popups and decorations), lower layer surfaces.
pub fn space_elements<R: WaycoreRenderer>(
    renderer: &mut R,
    space: &Space<Window>,
    windows: &HashMap<WindowId, WindowMeta>,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<WaycoreRenderElement<R>> {
    let output_loc = space.output_geometry(output).map(|g| g.loc).unwrap_or_default();
    let mut elements = layer_elements(renderer, output, &[Layer::Overlay, Layer::Top], scale);
    for window in space.elements().rev() {
        let Some(loc) = space.element_location(window) else {
            continue;
        };
        // A window's buffer can be bigger than its geometry (client-side
        // shadows); the geometry's offset says where the visible part starts.
        let render_loc = (loc - window.geometry().loc - output_loc).to_physical_precise_round(scale);
        elements.extend(window.render_elements::<WaycoreRenderElement<R>>(renderer, render_loc, scale, 1.0));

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
                Ok(element) => elements.push(WaycoreRenderElement::Memory(element)),
                Err(err) => tracing::warn!(?err, "failed to upload a decoration"),
            }
        }
    }
    elements.extend(layer_elements(
        renderer,
        output,
        &[Layer::Bottom, Layer::Background],
        scale,
    ));
    elements
}

/// The cursor's render elements for this frame.
///
/// Takes the individual fields rather than `&mut Waycore` so the backend can
/// call it while it also holds its renderer.
pub fn cursor_elements<R: WaycoreRenderer>(
    renderer: &mut R,
    status: &mut CursorImageStatus,
    cursor: &Cursor,
    pointer_location: Option<Point<f64, Logical>>,
    time: Duration,
    scale: Scale<f64>,
) -> Vec<WaycoreRenderElement<R>> {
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
        CursorImageStatus::Named(icon) => {
            let frame = cursor.frame_for(*icon, time);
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
                Ok(element) => vec![WaycoreRenderElement::Memory(element)],
                Err(err) => {
                    tracing::warn!(?err, "failed to upload the cursor image");
                    Vec::new()
                }
            }
        }
    }
}

/// presentation-time: collects the "your frame is on screen" callbacks of
/// every surface shown on `output` in the frame whose element states are
/// `states`. The backend calls `presented` on the result once the frame
/// really reaches the screen (at vblank on hardware), so video players and
/// games know exactly when each frame was shown.
///
/// First records each surface's *primary scanout output* (the monitor that
/// shows most of it): a surface on two monitors gets its feedback from
/// that one only.
pub fn presentation_feedback(
    output: &Output,
    space: &Space<Window>,
    states: &RenderElementStates,
) -> OutputPresentationFeedback {
    let update = |surface: &WlSurface, data: &SurfaceData| {
        update_surface_primary_scanout_output(
            surface,
            output,
            data,
            None,
            states,
            default_primary_scanout_output_compare,
        );
    };
    let flags = |surface: &WlSurface, _: &SurfaceData| {
        surface_presentation_feedback_flags_from_states(surface, None, states)
    };
    let mut feedback = OutputPresentationFeedback::new(output);
    for window in space.elements() {
        window.with_surfaces(update);
        if space.outputs_for_element(window).contains(output) {
            window.take_presentation_feedback(&mut feedback, surface_primary_scanout_output, flags);
        }
    }
    let map = layer_map_for_output(output);
    for layer in map.layers() {
        layer.with_surfaces(update);
        layer.take_presentation_feedback(&mut feedback, surface_primary_scanout_output, flags);
    }
    feedback
}

impl Waycore {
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
        for layer in layer_map_for_output(output).layers() {
            layer.send_frame(output, time, throttle, |_, _| Some(output.clone()));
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

/// Draws `elements` into an offscreen buffer and saves it as a PNG (for
/// `waycorectl screenshot`). `size` is the output size in pixels.
///
/// `T` is the renderer's offscreen buffer type (for `GlesRenderer`, a
/// `GlesTexture`); the backend names it, since it knows its renderer.
pub fn save_screenshot<R, T>(
    renderer: &mut R,
    elements: &[WaycoreRenderElement<R>],
    size: smithay::utils::Size<i32, Physical>,
    scale: Scale<f64>,
    path: &std::path::Path,
) -> anyhow::Result<()>
where
    R: WaycoreRenderer + Offscreen<T> + Bind<T> + ExportMem,
    T: Texture,
{
    use smithay::backend::{
        allocator::Fourcc,
        renderer::{TextureMapping, damage::OutputDamageTracker},
    };
    use smithay::utils::{Rectangle, Transform};

    // Renderer errors aren't all `Send + Sync`, so they can't go into an
    // `anyhow::Error` directly; their message can.
    let err = |what: &'static str| move |e: R::Error| anyhow::anyhow!("{what}: {e}");
    let mut buffer: T = renderer
        .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
        .map_err(err("couldn't create the offscreen buffer"))?;
    let mut framebuffer = renderer.bind(&mut buffer).map_err(err("couldn't bind it"))?;
    // A fresh tracker with age 0 draws every pixel.
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
    tracker
        .render_output(renderer, &mut framebuffer, 0, elements, CLEAR_COLOR)
        .map_err(|err| anyhow::anyhow!("render failed: {err:?}"))?;

    let mapping = renderer
        .copy_framebuffer(
            &framebuffer,
            Rectangle::from_size((size.w, size.h).into()),
            Fourcc::Abgr8888,
        )
        .map_err(err("couldn't copy the frame"))?;
    let flipped = mapping.flipped();
    let pixels = renderer
        .map_texture(&mapping)
        .map_err(err("couldn't read the frame"))?;
    let stride = size.w as usize * 4;
    let mut rows: Vec<&[u8]> = pixels.chunks_exact(stride).take(size.h as usize).collect();
    // Some renderers (OpenGL) store images bottom row first; `flipped` says
    // whether the mapping already turned that around.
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

/// Fills a screencopy client's shared-memory buffer from an offscreen render.
/// The advertised XRGB format is B,G,R,X in memory on little-endian systems.
pub fn capture_screencopy<R, T>(
    renderer: &mut R,
    elements: &[WaycoreRenderElement<R>],
    size: smithay::utils::Size<i32, Physical>,
    scale: Scale<f64>,
    request: &crate::protocols::handlers::screencopy::PendingCapture,
) -> anyhow::Result<Vec<u8>>
where
    R: WaycoreRenderer + Offscreen<T> + Bind<T> + ExportMem,
    T: Texture,
{
    use smithay::{
        backend::{
            allocator::Fourcc,
            renderer::{TextureMapping, damage::OutputDamageTracker},
        },
        utils::{Rectangle, Transform},
        wayland::shm::with_buffer_contents_mut,
    };
    let err = |e: R::Error| anyhow::anyhow!("{e}");
    let mut target: T = renderer
        .create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())
        .map_err(err)?;
    let mut fb = renderer.bind(&mut target).map_err(err)?;
    OutputDamageTracker::new(size, scale, Transform::Normal)
        .render_output(renderer, &mut fb, 0, elements, CLEAR_COLOR)
        .map_err(|e| anyhow::anyhow!("render failed: {e:?}"))?;
    let mapping = renderer
        .copy_framebuffer(
            &fb,
            Rectangle::from_size((size.w, size.h).into()),
            Fourcc::Abgr8888,
        )
        .map_err(err)?;
    let flipped = mapping.flipped();
    let pixels = renderer.map_texture(&mapping).map_err(err)?;
    let region = request.region;
    let full_stride = size.w as usize * 4;
    let stride = region.size.w as usize * 4;
    let mut captured = Vec::with_capacity(stride * region.size.h as usize);
    with_buffer_contents_mut(&request.buffer, |ptr, len, data| {
        let offset = data.offset as usize;
        let total = stride * region.size.h as usize;
        if offset.checked_add(total).is_none_or(|end| end > len) {
            return false;
        }
        for y in 0..region.size.h as usize {
            let sy = region.loc.y as usize + y;
            let sy = if flipped { sy } else { size.h as usize - 1 - sy };
            let start = sy * full_stride + region.loc.x as usize * 4;
            let Some(row) = pixels.get(start..start + stride) else {
                return false;
            };
            for (x, pixel) in row.chunks_exact(4).enumerate() {
                let bgra = [pixel[2], pixel[1], pixel[0], 255];
                captured.extend_from_slice(&bgra);
                // The client owns this shared memory and may mutate it concurrently;
                // never create a Rust reference into it.
                unsafe {
                    std::ptr::copy_nonoverlapping(bgra.as_ptr(), ptr.add(offset + y * stride + x * 4), 4);
                }
            }
        }
        true
    })
    .map_err(|e| anyhow::anyhow!("invalid shared memory: {e}"))?
    .then_some(captured)
    .ok_or_else(|| anyhow::anyhow!("invalid buffer bounds"))
}
