//! Server-side decorations: asking the decorator plugin for a frame, turning
//! its primitives into pixels, and caching the result (DESIGN.md section 7).
//!
//! **Negotiation.** An app that supports server-side decorations creates an
//! `xdg-decoration` object for its window (see `handlers/decoration.rs`). The
//! decorator plugin picks the mode, and the app learns it from its next
//! `configure`. Only once the app has *acked* that configure with
//! `ServerSide` do we draw a frame ([`Waycore::is_ssd`]); before that, it may
//! still be drawing its own.
//!
//! **Geometry.** The window's position in the `Space` is its *content*
//! position. The frame is drawn around it, `insets` further out.
//!
//! **Pixels.** The frame is drawn on the CPU into four strips (top, bottom,
//! left, right) instead of one big image: the middle is covered by the app
//! anyway, and a 1920x1080 mostly-transparent image would waste memory and
//! upload time. Each strip becomes a `MemoryRenderBuffer`, which the renderer
//! uploads as a texture once and reuses until the frame changes.

use cosmic_text::{
    Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    desktop::Window,
    utils::{Logical, Point, Transform},
};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform as SkTransform};
use waycore_plugin_api::{Canvas, Color, DecoLayout, Insets, Primitive, Rect, Size};

use crate::{Waycore, state::window_id};

/// What a drawn frame depends on. When any of it changes, it is redrawn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DecoKey {
    title: String,
    focused: bool,
    maximized: bool,
    size: Size,
    /// Pixels per logical pixel of the window's monitor (rounded up).
    scale: i32,
}

/// A window's current server-side frame.
pub struct Decoration {
    pub layout: DecoLayout,
    key: DecoKey,
    /// Pixel strips and their offsets from the frame's top-left corner.
    pub strips: Vec<(Point<i32, Logical>, MemoryRenderBuffer)>,
}

impl Waycore {
    /// Brings every window's frame up to date. Runs once per event-loop
    /// iteration; cheap when nothing changed.
    pub fn refresh_decorations(&mut self) {
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for window in windows {
            let Some(id) = window_id(&window) else { continue };
            if !self.is_ssd(&window) {
                if let Some(meta) = self.windows.get_mut(&id)
                    && meta.decoration.take().is_some()
                {
                    self.queue_redraw();
                }
                continue;
            }
            let Some(mut info) = self.window_info(&window) else {
                continue;
            };
            let key = DecoKey {
                title: info.title.clone(),
                focused: info.focused,
                maximized: info.maximized,
                size: info.rect.size(),
                // Drawn at the highest scale of the monitors it's on, so
                // it's sharp on HiDPI screens (and downscaled elsewhere).
                scale: self
                    .space
                    .outputs_for_element(&window)
                    .iter()
                    .map(|o| o.current_scale().fractional_scale().ceil() as i32)
                    .max()
                    .unwrap_or(1)
                    .max(1),
            };
            if self
                .windows
                .get(&id)
                .and_then(|m| m.decoration.as_ref())
                .is_some_and(|d| d.key == key)
            {
                continue;
            }

            let drawn = self.with_plugins(|host, world, commands| {
                let layout = host.deco_layout(world, commands, &info)?;
                info.frame = layout.insets.grow(info.rect);
                let mut canvas = Canvas::new(info.frame.size());
                host.deco_draw(world, commands, &info, &mut canvas)
                    .then_some((layout, canvas))
            });
            let scale = key.scale;
            let decoration = drawn.map(|(layout, canvas)| Decoration {
                strips: self.deco_rasterizer.rasterize(&canvas, layout.insets, scale),
                layout,
                key,
            });
            if let Some(meta) = self.windows.get_mut(&id) {
                meta.decoration = decoration;
            }
            self.queue_redraw();
        }
    }
}

/// Turns [`Primitive`]s into pixels.
#[derive(Default)]
pub struct DecoRasterizer {
    /// Loaded on first use: scanning the system fonts takes a moment, and a
    /// session without server-side decorations never needs it.
    fonts: Option<(FontSystem, SwashCache)>,
}

impl DecoRasterizer {
    /// Draws the canvas into one buffer per non-empty inset strip, at
    /// `scale` pixels per logical pixel.
    pub fn rasterize(
        &mut self,
        canvas: &Canvas,
        insets: Insets,
        scale: i32,
    ) -> Vec<(Point<i32, Logical>, MemoryRenderBuffer)> {
        let Size { w, h } = canvas.size();
        let side_h = h - insets.top - insets.bottom;
        let strips = [
            Rect::new(0, 0, w, insets.top),
            Rect::new(0, h - insets.bottom, w, insets.bottom),
            Rect::new(0, insets.top, insets.left, side_h),
            Rect::new(w - insets.right, insets.top, insets.right, side_h),
        ];
        strips
            .into_iter()
            .filter(|r| r.w > 0 && r.h > 0)
            .filter_map(|strip| {
                let mut pixmap = Pixmap::new((strip.w * scale) as u32, (strip.h * scale) as u32)?;
                for primitive in canvas.primitives() {
                    if intersects(bounds(primitive), strip) {
                        self.draw(&mut pixmap, primitive, -strip.x, -strip.y, scale);
                    }
                }
                // tiny-skia stores premultiplied RGBA bytes, which DRM calls
                // ABGR8888 (it names formats by a little-endian 32-bit word).
                let buffer = MemoryRenderBuffer::from_slice(
                    pixmap.data(),
                    Fourcc::Abgr8888,
                    (strip.w * scale, strip.h * scale),
                    scale,
                    Transform::Normal,
                    None,
                );
                Some((Point::from((strip.x, strip.y)), buffer))
            })
            .collect()
    }

    /// Draws one primitive, shifted by (`dx`, `dy`) logical pixels, at `scale`.
    fn draw(&mut self, pixmap: &mut Pixmap, primitive: &Primitive, dx: i32, dy: i32, scale: i32) {
        // Shapes are given in logical pixels; the transform scales them.
        let id = SkTransform::from_scale(scale as f32, scale as f32);
        let fill = |pixmap: &mut Pixmap, r: Rect, color: Color| {
            if let Some(rect) =
                tiny_skia::Rect::from_xywh((r.x + dx) as f32, (r.y + dy) as f32, r.w as f32, r.h as f32)
            {
                pixmap.fill_rect(rect, &paint(color), id, None);
            }
        };
        match primitive {
            Primitive::Rect { rect, color } => fill(pixmap, *rect, *color),
            Primitive::Border { rect, width, color } => {
                let (r, b) = (*rect, (*width).min(rect.w / 2).min(rect.h / 2).max(0));
                fill(pixmap, Rect::new(r.x, r.y, r.w, b), *color);
                fill(pixmap, Rect::new(r.x, r.y + r.h - b, r.w, b), *color);
                fill(pixmap, Rect::new(r.x, r.y + b, b, r.h - 2 * b), *color);
                fill(pixmap, Rect::new(r.x + r.w - b, r.y + b, b, r.h - 2 * b), *color);
            }
            Primitive::RoundedRect { rect, radius, color } => {
                let r = Rect::new(rect.x + dx, rect.y + dy, rect.w, rect.h);
                if let Some(path) = rounded_rect(r, *radius) {
                    pixmap.fill_path(&path, &paint(*color), FillRule::Winding, id, None);
                }
            }
            Primitive::Circle {
                center,
                radius,
                color,
            } => {
                if let Some(path) =
                    PathBuilder::from_circle((center.x + dx) as f32, (center.y + dy) as f32, *radius)
                {
                    pixmap.fill_path(&path, &paint(*color), FillRule::Winding, id, None);
                }
            }
            Primitive::Line {
                from,
                to,
                width,
                color,
            } => {
                let mut pb = PathBuilder::new();
                pb.move_to((from.x + dx) as f32 + 0.5, (from.y + dy) as f32 + 0.5);
                pb.line_to((to.x + dx) as f32 + 0.5, (to.y + dy) as f32 + 0.5);
                if let Some(path) = pb.finish() {
                    let stroke = Stroke {
                        width: *width,
                        line_cap: tiny_skia::LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &paint(*color), &stroke, id, None);
                }
            }
            Primitive::Text {
                pos,
                text,
                size,
                color,
                max_width,
            } => {
                let at = waycore_plugin_api::Point::new((pos.x + dx) * scale, (pos.y + dy) * scale);
                self.draw_text(pixmap, at, text, *size * scale as f32, *color, *max_width * scale);
            }
            other => tracing::debug!(?other, "decoration primitive not supported yet"),
        }
    }

    /// Draws a line of text; everything here is in *pixels* (already scaled).
    fn draw_text(
        &mut self,
        pixmap: &mut Pixmap,
        pos: waycore_plugin_api::Point,
        text: &str,
        size: f32,
        color: Color,
        max_width: i32,
    ) {
        if text.is_empty() || max_width <= 0 {
            return;
        }
        let (fonts, cache) = self.fonts.get_or_insert_with(|| {
            let start = std::time::Instant::now();
            let fonts = FontSystem::new();
            tracing::info!(elapsed = ?start.elapsed(), "loaded system fonts for decorations");
            (fonts, SwashCache::new())
        });
        let line_height = size * 1.2;
        let mut buffer = Buffer::new(fonts, Metrics::new(size, line_height));
        buffer.set_wrap(Wrap::None);
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        buffer.set_size(Some(max_width as f32), Some(line_height));
        buffer.set_text(
            text,
            &Attrs::new().family(Family::SansSerif),
            Shaping::Advanced,
            None,
        );

        let base = cosmic_text::Color::rgba(color.r, color.g, color.b, color.a);
        let id = SkTransform::identity();
        buffer.draw(fonts, cache, base, |x, y, w, h, c| {
            // Called for every covered pixel run, with coverage in alpha.
            if c.a() == 0 || x >= max_width {
                return;
            }
            let px = Color::rgba(c.r(), c.g(), c.b(), c.a());
            if let Some(rect) =
                tiny_skia::Rect::from_xywh((pos.x + x) as f32, (pos.y + y) as f32, w as f32, h as f32)
            {
                pixmap.fill_rect(rect, &paint(px), id, None);
            }
        });
    }
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint.anti_alias = true;
    paint
}

/// A rounded rectangle path (tiny-skia has no builder for one).
fn rounded_rect(r: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
    let k = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + k, y);
    pb.line_to(x + w - k, y);
    pb.quad_to(x + w, y, x + w, y + k);
    pb.line_to(x + w, y + h - k);
    pb.quad_to(x + w, y + h, x + w - k, y + h);
    pb.line_to(x + k, y + h);
    pb.quad_to(x, y + h, x, y + h - k);
    pb.line_to(x, y + k);
    pb.quad_to(x, y, x + k, y);
    pb.close();
    pb.finish()
}

/// Roughly where a primitive draws, to skip strips it can't touch.
fn bounds(p: &Primitive) -> Option<Rect> {
    Some(match p {
        Primitive::Rect { rect, .. }
        | Primitive::RoundedRect { rect, .. }
        | Primitive::Border { rect, .. } => *rect,
        Primitive::Text {
            pos, size, max_width, ..
        } => Rect::new(pos.x, pos.y, *max_width, (size * 1.5).ceil() as i32),
        // Lines and circles are small; just draw them everywhere.
        _ => return None,
    })
}

fn intersects(a: Option<Rect>, b: Rect) -> bool {
    let Some(a) = a else { return true };
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[cfg(test)]
mod tests {
    use waycore_plugin_api::Point as P;

    use super::*;

    #[test]
    fn strips_cover_only_the_frame() {
        let mut canvas = Canvas::new(Size::new(110, 140));
        canvas.push(Primitive::Rect {
            rect: Rect::new(0, 0, 110, 140),
            color: Color::rgb(255, 0, 0),
        });
        let insets = Insets {
            top: 30,
            right: 5,
            bottom: 10,
            left: 5,
        };
        let strips = DecoRasterizer::default().rasterize(&canvas, insets, 1);
        let offsets: Vec<_> = strips.iter().map(|(p, _)| (p.x, p.y)).collect();
        assert_eq!(offsets, vec![(0, 0), (0, 130), (0, 30), (105, 30)]);
    }

    #[test]
    fn zero_insets_give_no_strips() {
        let canvas = Canvas::new(Size::new(100, 100));
        assert!(
            DecoRasterizer::default()
                .rasterize(&canvas, Insets::ZERO, 1)
                .is_empty()
        );
    }

    #[test]
    fn bounds_skip_far_away_text() {
        let text = Primitive::Text {
            pos: P::new(10, 5),
            text: "x".into(),
            size: 13.0,
            color: Color::rgb(0, 0, 0),
            max_width: 100,
        };
        assert!(intersects(bounds(&text), Rect::new(0, 0, 200, 30)));
        assert!(!intersects(bounds(&text), Rect::new(0, 200, 200, 5)));
    }
}
