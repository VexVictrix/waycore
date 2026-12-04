//! Dragging a window around.

use smithay::{
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
        GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData, MotionEvent, PointerGrab,
        PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
};

use super::passthrough_pointer_grab_methods;
use crate::Waycore;

pub struct MoveSurfaceGrab {
    /// Where the pointer was and which button was held when the grab started.
    pub start_data: PointerGrabStartData<Waycore>,
    pub window: Window,
    pub initial_window_location: Point<i32, Logical>,
}

impl PointerGrab<Waycore> for MoveSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut Waycore,
        handle: &mut PointerInnerHandle<'_, Waycore>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // While the grab is active, no client has pointer focus.
        handle.motion(data, None, event);

        let delta = event.location - self.start_data.location;
        let new_location = self.initial_window_location.to_f64() + delta;
        data.space
            .map_element(self.window.clone(), new_location.to_i32_round(), true);
        // X11 apps place their own menus, so they must know where they are.
        data.sync_x11_geometry(&self.window);
        data.queue_redraw();
    }

    fn button(
        &mut self,
        data: &mut Waycore,
        handle: &mut PointerInnerHandle<'_, Waycore>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if !handle.current_pressed().contains(&self.start_data.button) {
            // The button that started the drag is up: the move is over.
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn unset(&mut self, _data: &mut Waycore) {}

    passthrough_pointer_grab_methods!();
}
