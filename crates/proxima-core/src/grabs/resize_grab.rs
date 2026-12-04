//! Resizing a window by dragging an edge or corner.
//!
//! The compositor can't resize a client's buffer itself. During the drag it
//! keeps sending `configure` events with the new size; the client redraws at
//! that size and commits. When the left or top edge is dragged, the window
//! must also move so the opposite edge stays put, and that move can only
//! happen once the client has actually committed the new size. Hence the
//! small state machine in [`ResizeSurfaceState`].

use std::cell::RefCell;

use smithay::{
    desktop::{Space, Window},
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
        GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData, MotionEvent, PointerGrab,
        PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel, wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{compositor, shell::xdg::SurfaceCachedState},
};

use super::passthrough_pointer_grab_methods;
use crate::Proxima;

/// Which edges of a window are being dragged. A corner is two edges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edges {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

impl From<proxima_plugin_api::Edges> for Edges {
    fn from(e: proxima_plugin_api::Edges) -> Self {
        Self {
            top: e.top,
            bottom: e.bottom,
            left: e.left,
            right: e.right,
        }
    }
}

impl From<xdg_toplevel::ResizeEdge> for Edges {
    fn from(edge: xdg_toplevel::ResizeEdge) -> Self {
        use xdg_toplevel::ResizeEdge as E;
        Self {
            top: matches!(edge, E::Top | E::TopLeft | E::TopRight),
            bottom: matches!(edge, E::Bottom | E::BottomLeft | E::BottomRight),
            left: matches!(edge, E::Left | E::TopLeft | E::BottomLeft),
            right: matches!(edge, E::Right | E::TopRight | E::BottomRight),
        }
    }
}

pub struct ResizeSurfaceGrab {
    start_data: PointerGrabStartData<Proxima>,
    window: Window,
    edges: Edges,
    initial_rect: Rectangle<i32, Logical>,
    last_window_size: Size<i32, Logical>,
}

impl ResizeSurfaceGrab {
    pub fn start(
        start_data: PointerGrabStartData<Proxima>,
        window: Window,
        edges: Edges,
        initial_rect: Rectangle<i32, Logical>,
    ) -> Self {
        if let Some(toplevel) = window.toplevel() {
            ResizeSurfaceState::with(toplevel.wl_surface(), |state| {
                *state = ResizeSurfaceState::Resizing { edges, initial_rect };
            });
            // Tell the client a resize is in progress (some draw differently).
            toplevel.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Resizing);
            });
            toplevel.send_pending_configure();
        }
        Self {
            start_data,
            window,
            edges,
            initial_rect,
            last_window_size: initial_rect.size,
        }
    }
}

/// The new size for a drag of `delta` pixels, clamped to the client's limits.
///
/// `min` and `max` come from the client; 0 means "no limit".
pub(crate) fn resized(
    initial: Size<i32, Logical>,
    edges: Edges,
    delta: Point<f64, Logical>,
    min: Size<i32, Logical>,
    max: Size<i32, Logical>,
) -> Size<i32, Logical> {
    let mut w = initial.w;
    let mut h = initial.h;
    if edges.left {
        w = (initial.w as f64 - delta.x) as i32;
    } else if edges.right {
        w = (initial.w as f64 + delta.x) as i32;
    }
    if edges.top {
        h = (initial.h as f64 - delta.y) as i32;
    } else if edges.bottom {
        h = (initial.h as f64 + delta.y) as i32;
    }
    let max_w = if max.w == 0 { i32::MAX } else { max.w };
    let max_h = if max.h == 0 { i32::MAX } else { max.h };
    Size::from((
        w.clamp(min.w.max(1), max_w.max(1)),
        h.clamp(min.h.max(1), max_h.max(1)),
    ))
}

impl ResizeSurfaceGrab {
    /// X11 windows take position and size together, so the opposite edge
    /// can be kept still right away (no waiting for a commit).
    fn resize_x11(
        &mut self,
        data: &mut Proxima,
        x11: &smithay::xwayland::X11Surface,
        delta: Point<f64, Logical>,
    ) {
        let min = x11.min_size().unwrap_or_default();
        let max = x11.max_size().unwrap_or_default();
        let size = resized(self.initial_rect.size, self.edges, delta, min, max);
        self.last_window_size = size;
        let mut loc = self.initial_rect.loc;
        if self.edges.left {
            loc.x += self.initial_rect.size.w - size.w;
        }
        if self.edges.top {
            loc.y += self.initial_rect.size.h - size.h;
        }
        data.space.map_element(self.window.clone(), loc, false);
        if let Err(err) = x11.configure(Rectangle::new(loc, size)) {
            tracing::debug!(?err, "couldn't resize the X11 window");
        }
        data.queue_redraw();
    }
}

impl PointerGrab<Proxima> for ResizeSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut Proxima,
        handle: &mut PointerInnerHandle<'_, Proxima>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // While the grab is active, no client has pointer focus.
        handle.motion(data, None, event);

        let Some(toplevel) = self.window.toplevel() else {
            if let Some(x11) = self.window.x11_surface().cloned() {
                self.resize_x11(data, &x11, event.location - self.start_data.location);
            }
            return;
        };
        let (min, max) = compositor::with_states(toplevel.wl_surface(), |states| {
            let mut guard = states.cached_state.get::<SurfaceCachedState>();
            let current = guard.current();
            (current.min_size, current.max_size)
        });
        let delta = event.location - self.start_data.location;
        self.last_window_size = resized(self.initial_rect.size, self.edges, delta, min, max);

        toplevel.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Resizing);
            state.size = Some(self.last_window_size);
        });
        toplevel.send_pending_configure();
    }

    fn button(
        &mut self,
        data: &mut Proxima,
        handle: &mut PointerInnerHandle<'_, Proxima>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().contains(&self.start_data.button) {
            return;
        }
        // The button is up: end the grab and send the final size.
        handle.unset_grab(self, data, event.serial, event.time, true);
        let Some(toplevel) = self.window.toplevel() else {
            return;
        };
        toplevel.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Resizing);
            state.size = Some(self.last_window_size);
        });
        toplevel.send_pending_configure();
        ResizeSurfaceState::with(toplevel.wl_surface(), |state| {
            *state = ResizeSurfaceState::WaitingForLastCommit {
                edges: self.edges,
                initial_rect: self.initial_rect,
            };
        });
    }

    fn unset(&mut self, _data: &mut Proxima) {}

    passthrough_pointer_grab_methods!();
}

/// Per-surface resize state, stored in the surface's data map.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ResizeSurfaceState {
    #[default]
    Idle,
    Resizing {
        edges: Edges,
        initial_rect: Rectangle<i32, Logical>,
    },
    /// The drag ended; one more commit (with the final size) is expected.
    WaitingForLastCommit {
        edges: Edges,
        initial_rect: Rectangle<i32, Logical>,
    },
}

impl ResizeSurfaceState {
    fn with<T>(surface: &WlSurface, f: impl FnOnce(&mut Self) -> T) -> T {
        compositor::with_states(surface, |states| {
            states.data_map.insert_if_missing(RefCell::<Self>::default);
            let state = states
                .data_map
                .get::<RefCell<Self>>()
                .expect("inserted just above");
            f(&mut state.borrow_mut())
        })
    }

    /// Called on every commit; returns the resize in progress, if any.
    fn commit(&mut self) -> Option<(Edges, Rectangle<i32, Logical>)> {
        match *self {
            Self::Resizing { edges, initial_rect } => Some((edges, initial_rect)),
            Self::WaitingForLastCommit { edges, initial_rect } => {
                *self = Self::Idle;
                Some((edges, initial_rect))
            }
            Self::Idle => None,
        }
    }
}

/// Call on every commit: moves the window when its left or top edge was dragged,
/// so the right/bottom edge stays where it was.
pub fn handle_commit(space: &mut Space<Window>, surface: &WlSurface) {
    let Some(window) = space
        .elements()
        .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
        .cloned()
    else {
        return;
    };
    let Some(mut location) = space.element_location(&window) else {
        return;
    };
    let size = window.geometry().size;

    let Some((edges, initial_rect)) = ResizeSurfaceState::with(surface, |state| state.commit()) else {
        return;
    };
    if !edges.left && !edges.top {
        return;
    }
    if edges.left {
        location.x = initial_rect.loc.x + (initial_rect.size.w - size.w);
    }
    if edges.top {
        location.y = initial_rect.loc.y + (initial_rect.size.h - size.h);
    }
    space.map_element(window, location, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Client min/max size of 0 means "no limit".
    fn no_limit() -> Size<i32, Logical> {
        (0, 0).into()
    }

    fn edges(top: bool, bottom: bool, left: bool, right: bool) -> Edges {
        Edges {
            top,
            bottom,
            left,
            right,
        }
    }

    #[test]
    fn dragging_bottom_right_grows() {
        let size = resized(
            (400, 300).into(),
            edges(false, true, false, true),
            (50.0, 20.0).into(),
            no_limit(),
            no_limit(),
        );
        assert_eq!(size, (450, 320).into());
    }

    #[test]
    fn dragging_top_left_outward_grows() {
        // Moving the top-left corner up and left (negative delta) grows the window.
        let size = resized(
            (400, 300).into(),
            edges(true, false, true, false),
            (-50.0, -20.0).into(),
            no_limit(),
            no_limit(),
        );
        assert_eq!(size, (450, 320).into());
    }

    #[test]
    fn respects_client_limits() {
        let size = resized(
            (400, 300).into(),
            edges(false, true, false, true),
            (-1000.0, 1000.0).into(),
            (100, 100).into(),
            (0, 500).into(),
        );
        assert_eq!(size, (100, 500).into());
    }

    #[test]
    fn never_shrinks_below_one_pixel() {
        let size = resized(
            (10, 10).into(),
            edges(false, true, false, true),
            (-50.0, -50.0).into(),
            no_limit(),
            no_limit(),
        );
        assert_eq!(size, (1, 1).into());
    }
}
