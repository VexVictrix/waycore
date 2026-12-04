//! Cursor images, loaded from an xcursor theme.
//!
//! Clients set the cursor in one of two ways: their own *cursor surface* (an
//! ordinary `wl_surface` with the cursor role), or a *named shape* through
//! the cursor-shape protocol (`text` over a text field, `pointer` over a
//! link, resize arrows on edges). For named shapes, and when no client sets
//! one (the empty background), Waycore draws the image from the user's
//! xcursor theme: the same `.xcursor` files X11 used, in
//! `/usr/share/icons/<theme>/cursors/`. Every shape is loaded once at
//! startup, so drawing never reads files.

use std::{collections::HashMap, time::Duration};

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    input::pointer::CursorIcon,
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

/// Every named shape of the cursor-shape protocol, besides `Default`.
const SHAPES: [CursorIcon; 35] = {
    use CursorIcon::*;
    [
        ContextMenu,
        Help,
        Pointer,
        Progress,
        Wait,
        Cell,
        Crosshair,
        Text,
        VerticalText,
        Alias,
        Copy,
        Move,
        NoDrop,
        NotAllowed,
        Grab,
        Grabbing,
        EResize,
        NResize,
        NeResize,
        NwResize,
        SResize,
        SeResize,
        SwResize,
        WResize,
        EwResize,
        NsResize,
        NeswResize,
        NwseResize,
        ColResize,
        RowResize,
        AllScroll,
        ZoomIn,
        ZoomOut,
        DndAsk,
        AllResize,
    ]
};

/// The loaded cursor images (each possibly animated).
pub struct Cursor {
    /// The `default` arrow.
    frames: Vec<CursorFrame>,
    /// Named shapes the theme has. Missing ones show the default arrow.
    named: HashMap<CursorIcon, Vec<CursorFrame>>,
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

        let cursor_theme = CursorTheme::load(&theme);
        let frames = match load_theme_cursor(&cursor_theme, "default", size) {
            Ok(frames) => frames,
            Err(err) => {
                tracing::warn!(%theme, "can't load the xcursor theme ({err}); using a built-in cursor");
                vec![fallback_arrow()]
            }
        };
        // Each shape under its CSS name, else under one of its older X11
        // names (themes differ: `pointer` is often `hand2`).
        let named: HashMap<_, _> = SHAPES
            .iter()
            .filter_map(|&icon| {
                std::iter::once(icon.name())
                    .chain(icon.alt_names().iter().copied())
                    .find_map(|name| load_theme_cursor(&cursor_theme, name, size).ok())
                    .map(|frames| (icon, frames))
            })
            .collect();
        tracing::debug!(%theme, size, shapes = named.len(), "loaded xcursor theme");
        Self { frames, named }
    }

    /// The default arrow's frame to show at `time`.
    pub fn frame(&self, time: Duration) -> &CursorFrame {
        animated(&self.frames, time)
    }

    /// A named shape's frame to show at `time`; the default arrow when the
    /// theme doesn't have that shape.
    pub fn frame_for(&self, icon: CursorIcon, time: Duration) -> &CursorFrame {
        animated(self.named.get(&icon).unwrap_or(&self.frames), time)
    }
}

/// The frame of a (possibly animated) cursor to show at `time`.
fn animated(frames: &[CursorFrame], time: Duration) -> &CursorFrame {
    let total: u32 = frames.iter().map(|f| f.delay_ms).sum();
    if total == 0 {
        return &frames[0];
    }
    let mut t = (time.as_millis() % u128::from(total)) as u32;
    for frame in frames {
        if t < frame.delay_ms {
            return frame;
        }
        t -= frame.delay_ms;
    }
    &frames[0]
}

fn load_theme_cursor(theme: &CursorTheme, name: &str, size: u32) -> Result<Vec<CursorFrame>, String> {
    let path = theme
        .load_icon(name)
        .ok_or_else(|| format!("theme has no '{name}' cursor"))?;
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
