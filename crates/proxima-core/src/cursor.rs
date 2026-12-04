//! The default cursor image, loaded from an xcursor theme.
//!
//! Clients usually set their own cursor (a *cursor surface*, an ordinary
//! `wl_surface` with the cursor role). When none is set (pointer over the
//! empty background, or a client that asks for a named shape), Proxima draws
//! the `default` arrow from the user's xcursor theme: the same `.xcursor`
//! files X11 used, in `/usr/share/icons/<theme>/cursors/`.
//!
//! Named shapes (`text`, `pointer`, resize arrows...) arrive with the
//! cursor-shape protocol in M6; until then every named shape shows `default`.

use std::time::Duration;

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::{Logical, Point, Transform},
};
use xcursor::{CursorTheme, parser::parse_xcursor};

/// One frame of the default cursor, ready for the renderer.
pub struct CursorFrame {
    pub buffer: MemoryRenderBuffer,
    /// The pixel within the image that sits exactly at the pointer position
    /// (the arrow's tip).
    pub hotspot: Point<i32, Logical>,
    /// How long this frame shows in an animated cursor, in milliseconds.
    delay_ms: u32,
    /// The raw xcursor pixels (B, G, R, A bytes) and size, for X11 apps
    /// (the X server draws their default cursor itself).
    pub pixels: Vec<u8>,
    pub size: (u16, u16),
}

/// The loaded default cursor (possibly animated).
pub struct Cursor {
    frames: Vec<CursorFrame>,
}

impl Cursor {
    /// Loads `default` from `$XCURSOR_THEME` (or `default`) at `$XCURSOR_SIZE`
    /// (or 24). Falls back to a built-in arrow if the theme can't be read.
    pub fn load() -> Self {
        let theme = std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into());
        let size = std::env::var("XCURSOR_SIZE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(24u32);

        match load_theme_cursor(&theme, size) {
            Ok(frames) => {
                tracing::debug!(%theme, size, frames = frames.len(), "loaded xcursor theme");
                Self { frames }
            }
            Err(err) => {
                tracing::warn!(%theme, "can't load the xcursor theme ({err}); using a built-in cursor");
                Self {
                    frames: vec![fallback_arrow()],
                }
            }
        }
    }

    /// The frame to show at `time` (only matters for animated cursors).
    pub fn frame(&self, time: Duration) -> &CursorFrame {
        let total: u32 = self.frames.iter().map(|f| f.delay_ms).sum();
        if total == 0 {
            return &self.frames[0];
        }
        let mut t = (time.as_millis() % u128::from(total)) as u32;
        for frame in &self.frames {
            if t < frame.delay_ms {
                return frame;
            }
            t -= frame.delay_ms;
        }
        &self.frames[0]
    }
}

fn load_theme_cursor(theme: &str, size: u32) -> Result<Vec<CursorFrame>, String> {
    let path = CursorTheme::load(theme)
        .load_icon("default")
        .ok_or("theme has no 'default' cursor")?;
    let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let images = parse_xcursor(&data).ok_or("invalid xcursor file")?;

    // An xcursor file holds several sizes; pick the one closest to the request.
    let nominal = images
        .iter()
        .min_by_key(|img| img.size.abs_diff(size))
        .ok_or("xcursor file has no images")?
        .size;
    Ok(images
        .iter()
        .filter(|img| img.size == nominal)
        .map(|img| CursorFrame {
            // xcursor's "rgba" bytes are really B,G,R,A in memory, which is
            // DRM's Argb8888 on little-endian machines.
            buffer: MemoryRenderBuffer::from_slice(
                &img.pixels_rgba,
                Fourcc::Argb8888,
                (img.width as i32, img.height as i32),
                1,
                Transform::Normal,
                None,
            ),
            hotspot: (img.xhot as i32, img.yhot as i32).into(),
            delay_ms: img.delay,
            pixels: img.pixels_rgba.clone(),
            size: (img.width as u16, img.height as u16),
        })
        .collect())
}

/// A plain 12×18 arrow (black outline, white fill) for systems without a theme.
fn fallback_arrow() -> CursorFrame {
    const ART: [&str; 18] = [
        "X...........",
        "XX..........",
        "XoX.........",
        "XooX........",
        "XoooX.......",
        "XooooX......",
        "XoooooX.....",
        "XooooooX....",
        "XoooooooX...",
        "XooooooooX..",
        "XoooooooooX.",
        "XooooooXXXXX",
        "XoooXooX....",
        "XooXXooX....",
        "XoX..XooX...",
        "XX...XooX...",
        "X.....XooX..",
        ".......XX...",
    ];
    let (w, h) = (ART[0].len(), ART.len());
    let mut pixels = Vec::with_capacity(w * h * 4);
    for row in ART {
        for c in row.bytes() {
            // B, G, R, A
            pixels.extend_from_slice(match c {
                b'X' => &[0, 0, 0, 255],
                b'o' => &[255, 255, 255, 255],
                _ => &[0, 0, 0, 0],
            });
        }
    }
    CursorFrame {
        buffer: MemoryRenderBuffer::from_slice(
            &pixels,
            Fourcc::Argb8888,
            (w as i32, h as i32),
            1,
            Transform::Normal,
            None,
        ),
        hotspot: (0, 0).into(),
        delay_ms: 0,
        size: (w as u16, h as u16),
        pixels,
    }
}
