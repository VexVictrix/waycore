//! Plain geometry types, in logical pixels (DESIGN.md glossary: a logical
//! pixel is a physical pixel divided by the output scale).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

impl Size {
    pub const fn new(w: i32, h: i32) -> Self {
        Self { w, h }
    }
}

/// A rectangle: top-left corner plus size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn loc(&self) -> Point {
        Point::new(self.x, self.y)
    }

    pub const fn size(&self) -> Size {
        Size::new(self.w, self.h)
    }

    /// Whether the point lies inside (the right and bottom edges are outside).
    pub const fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.x + self.w && p.y < self.y + self.h
    }

    /// The point that centres a `size` inside this rectangle.
    pub const fn center_of(&self, size: Size) -> Point {
        Point::new(self.x + (self.w - size.w) / 2, self.y + (self.h - size.h) / 2)
    }
}

/// Which edges of a window a resize drags. A corner is two edges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Edges {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

impl Edges {
    pub const TOP: Self = Self::new(true, false, false, false);
    pub const BOTTOM: Self = Self::new(false, true, false, false);
    pub const LEFT: Self = Self::new(false, false, true, false);
    pub const RIGHT: Self = Self::new(false, false, false, true);
    pub const TOP_LEFT: Self = Self::new(true, false, true, false);
    pub const TOP_RIGHT: Self = Self::new(true, false, false, true);
    pub const BOTTOM_LEFT: Self = Self::new(false, true, true, false);
    pub const BOTTOM_RIGHT: Self = Self::new(false, true, false, true);

    pub const fn new(top: bool, bottom: bool, left: bool, right: bool) -> Self {
        Self {
            top,
            bottom,
            left,
            right,
        }
    }

    /// The corner of `rect` nearest to `p`.
    pub fn nearest_corner(rect: Rect, p: Point) -> Self {
        let left = p.x < rect.x + rect.w / 2;
        let top = p.y < rect.y + rect.h / 2;
        Self::new(top, !top, left, !left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_excludes_far_edges() {
        let r = Rect::new(10, 10, 5, 5);
        assert!(r.contains(Point::new(10, 10)));
        assert!(r.contains(Point::new(14, 14)));
        assert!(!r.contains(Point::new(15, 10)));
    }

    #[test]
    fn nearest_corner_picks_quadrant() {
        let r = Rect::new(0, 0, 100, 100);
        assert_eq!(Edges::nearest_corner(r, Point::new(10, 90)), Edges::BOTTOM_LEFT);
        assert_eq!(Edges::nearest_corner(r, Point::new(90, 10)), Edges::TOP_RIGHT);
    }
}
