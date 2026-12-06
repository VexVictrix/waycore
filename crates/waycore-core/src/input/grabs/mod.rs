//! Pointer grabs: moving and resizing windows with the mouse.
//!
//! Normally each pointer event goes to the surface under the cursor. A *grab*
//! temporarily redirects all pointer events to one handler instead, until it
//! ends (here: when the button that started it is released). While a window
//! is being dragged, no client gets pointer events.
//!
//! A grab starts from a client request (`xdg_toplevel.move`/`resize`, sent
//! when you drag a client-drawn title bar or border) or from Super+drag.

pub mod move_grab;
pub mod resize_grab;

pub use move_grab::MoveSurfaceGrab;
pub use resize_grab::{Edges, ResizeSurfaceGrab};

/// Implements the `PointerGrab` methods our grabs don't care about by passing
/// the event through unchanged (to nobody, since grabs clear pointer focus).
macro_rules! passthrough_pointer_grab_methods {
    () => {
        fn relative_motion(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            focus: Option<(WlSurface, Point<f64, Logical>)>,
            event: &RelativeMotionEvent,
        ) {
            handle.relative_motion(data, focus, event);
        }

        fn axis(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            details: AxisFrame,
        ) {
            handle.axis(data, details)
        }

        fn frame(&mut self, data: &mut Waycore, handle: &mut PointerInnerHandle<'_, Waycore>) {
            handle.frame(data);
        }

        fn gesture_swipe_begin(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GestureSwipeBeginEvent,
        ) {
            handle.gesture_swipe_begin(data, event)
        }

        fn gesture_swipe_update(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GestureSwipeUpdateEvent,
        ) {
            handle.gesture_swipe_update(data, event)
        }

        fn gesture_swipe_end(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GestureSwipeEndEvent,
        ) {
            handle.gesture_swipe_end(data, event)
        }

        fn gesture_pinch_begin(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GesturePinchBeginEvent,
        ) {
            handle.gesture_pinch_begin(data, event)
        }

        fn gesture_pinch_update(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GesturePinchUpdateEvent,
        ) {
            handle.gesture_pinch_update(data, event)
        }

        fn gesture_pinch_end(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GesturePinchEndEvent,
        ) {
            handle.gesture_pinch_end(data, event)
        }

        fn gesture_hold_begin(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GestureHoldBeginEvent,
        ) {
            handle.gesture_hold_begin(data, event)
        }

        fn gesture_hold_end(
            &mut self,
            data: &mut Waycore,
            handle: &mut PointerInnerHandle<'_, Waycore>,
            event: &GestureHoldEndEvent,
        ) {
            handle.gesture_hold_end(data, event)
        }

        fn start_data(&self) -> &PointerGrabStartData<Waycore> {
            &self.start_data
        }
    };
}
pub(crate) use passthrough_pointer_grab_methods;
