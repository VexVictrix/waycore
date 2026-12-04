//! Window decorations: modes, layout, hit regions and drawing primitives
//! (DESIGN.md section 7).
//!
//! A [`Decorator`](crate::Decorator) never touches the GPU. It describes the
//! frame as a list of [`Primitive`]s on a [`Canvas`], and the core turns them
//! into pixels (shapes with `tiny-skia`, text with `cosmic-text`) and caches
//! the result until the title, focus or size changes.

use serde::{Deserialize, Serialize};

use crate::{Edges, Point, Rect, Size};

/// Who draws a window's title bar and border.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoMode {
    /// The app draws its own (CSD). The default for apps that don't ask.
    #[default]
    ClientSide,
    /// Waycore draws them (SSD), using the decorator plugin.
    ServerSide,
}

/// How much frame surrounds the content on each side, in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Insets {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Insets {
    pub const ZERO: Self = Self {
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
    };

    /// The frame around a content rectangle.
    pub const fn grow(&self, content: Rect) -> Rect {
        Rect::new(
            content.x - self.left,
            content.y - self.top,
            content.w + self.left + self.right,
            content.h + self.top + self.bottom,
        )
    }

    /// The content inside a frame rectangle.
    pub const fn shrink(&self, frame: Rect) -> Rect {
        Rect::new(
            frame.x + self.left,
            frame.y + self.top,
            frame.w - self.left - self.right,
            frame.h - self.top - self.bottom,
        )
    }
}

/// What clicking a part of the frame does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DecoAction {
    /// Drag the window (the title bar).
    Move,
    /// Resize from these edges (borders and corners).
    Resize(Edges),
    Close,
    /// Toggle maximized.
    Maximize,
    /// Not supported yet: there is no way back from minimized until a
    /// taskbar exists (foreign-toplevel, M6). The core ignores it.
    Minimize,
    /// The window menu. Not supported yet; the core ignores it.
    Menu,
    /// Routed back to the decorator as [`Event::DecorationClicked`](crate::Event::DecorationClicked).
    Custom(u32),
}

/// A clickable part of the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DecoRegion {
    /// In frame coordinates: (0, 0) is the frame's top-left corner.
    pub rect: Rect,
    pub action: DecoAction,
}

/// The frame's size and its clickable parts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DecoLayout {
    pub insets: Insets,
    /// Checked in order; the first region containing the pointer wins.
    /// Frame pixels outside every region do nothing (but still block the click
    /// from reaching windows below).
    pub regions: Vec<DecoRegion>,
}

impl DecoLayout {
    /// The action at a point in frame coordinates, if any.
    pub fn action_at(&self, p: Point) -> Option<DecoAction> {
        self.regions.iter().find(|r| r.rect.contains(p)).map(|r| r.action)
    }
}

/// An sRGB colour with straight (not premultiplied) alpha.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Parses `#rrggbb` or `#rrggbbaa` (the `#` is optional).
    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.strip_prefix('#').unwrap_or(s);
        let byte = |i: usize| u8::from_str_radix(s.get(i..i + 2)?, 16).ok();
        match s.len() {
            6 => Some(Self::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Some(Self::rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }
}

/// One drawing operation, in frame coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Primitive {
    Rect {
        rect: Rect,
        color: Color,
    },
    RoundedRect {
        rect: Rect,
        radius: f32,
        color: Color,
    },
    /// The outline of a rectangle, drawn inside it.
    Border {
        rect: Rect,
        width: i32,
        color: Color,
    },
    /// A straight line, e.g. the strokes of a close button's "×".
    Line {
        from: Point,
        to: Point,
        width: f32,
        color: Color,
    },
    Circle {
        center: Point,
        radius: f32,
        color: Color,
    },
    /// One line of text in the system's default sans-serif font. `pos` is the
    /// top-left of the line box, which is about `size * 1.2` tall. Text wider
    /// than `max_width` is cut off.
    Text {
        pos: Point,
        text: String,
        size: f32,
        color: Color,
        max_width: i32,
    },
}

/// What a decorator draws into: a list of primitives for one frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Canvas {
    size: Size,
    primitives: Vec<Primitive>,
}

impl Canvas {
    /// Called by the core with the frame's size.
    pub fn new(size: Size) -> Self {
        Self {
            size,
            primitives: Vec::new(),
        }
    }

    /// The frame's size (content plus insets).
    pub fn size(&self) -> Size {
        self.size
    }

    pub fn push(&mut self, primitive: Primitive) {
        self.primitives.push(primitive);
    }

    pub fn primitives(&self) -> &[Primitive] {
        &self.primitives
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insets_round_trip() {
        let insets = Insets {
            top: 30,
            right: 2,
            bottom: 2,
            left: 2,
        };
        let content = Rect::new(100, 100, 400, 300);
        let frame = insets.grow(content);
        assert_eq!(frame, Rect::new(98, 70, 404, 332));
        assert_eq!(insets.shrink(frame), content);
    }

    #[test]
    fn hex_colours() {
        assert_eq!(Color::from_hex("#ff8000"), Some(Color::rgb(255, 128, 0)));
        assert_eq!(Color::from_hex("ff800080"), Some(Color::rgba(255, 128, 0, 128)));
        assert_eq!(Color::from_hex("#ff80"), None);
        assert_eq!(Color::from_hex("#gg8000"), None);
    }

    #[test]
    fn first_region_wins() {
        let layout = DecoLayout {
            insets: Insets::ZERO,
            regions: vec![
                DecoRegion {
                    rect: Rect::new(80, 0, 20, 20),
                    action: DecoAction::Close,
                },
                DecoRegion {
                    rect: Rect::new(0, 0, 100, 20),
                    action: DecoAction::Move,
                },
            ],
        };
        assert_eq!(layout.action_at(Point::new(85, 5)), Some(DecoAction::Close));
        assert_eq!(layout.action_at(Point::new(5, 5)), Some(DecoAction::Move));
        assert_eq!(layout.action_at(Point::new(5, 50)), None);
    }
}
