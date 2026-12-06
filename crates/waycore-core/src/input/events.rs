//! Input handling: from backend events to clients, grabs and commands.
//!
//! Every input event from any backend goes through
//! [`Waycore::process_input_event`]:
//!
//! - **Keys** first pass the input-filter plugins (the `keybinds` plugin is
//!   one). A filter that consumes a key turns it into commands, and the
//!   client never sees it. Everything else goes to the focused window.
//! - **Pointer motion** moves the cursor and gives pointer focus to the
//!   surface under it. Over a server-side frame, no client has focus. Mice
//!   report relative motion (libinput, on hardware); the nested window
//!   reports absolute positions.
//! - **Ctrl+Alt+F1...F12** switches VTs on hardware, before any plugin sees
//!   it: losing that would lock you into the session.
//! - **Buttons** also pass the input filters first (Mod+drag lives in the
//!   `keybinds` plugin). Then a click focuses and raises the window under the
//!   cursor (click-to-focus), and a click on its frame runs the frame
//!   region's action: move, resize, close, maximize.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent, InputTime,
        KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, ModifiersState, xkb},
        pointer::{AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, RelativeMotionEvent},
    },
    utils::{Logical, Point, SERIAL_COUNTER},
};
use waycore_api::{
    DecoAction, Event as PluginEvent, Flow, KeyEvent, Modifiers, PointerEvent, WindowStateChange,
};

use crate::{Waycore, compositor::windows::window_id, input::hit_test::Under};

/// The VT a key switches to: xkb maps Ctrl+Alt+F1...F12 to the keysyms
/// XF86Switch_VT_1...12.
fn vt_for(syms: &[Keysym]) -> Option<i32> {
    const FIRST: u32 = 0x1008_FE01; // XF86Switch_VT_1
    syms.iter()
        .map(|s| s.raw())
        .find(|raw| (FIRST..FIRST + 12).contains(raw))
        .map(|raw| (raw - FIRST + 1) as i32)
}

fn modifiers(mods: &ModifiersState) -> Modifiers {
    Modifiers {
        ctrl: mods.ctrl,
        alt: mods.alt,
        shift: mods.shift,
        logo: mods.logo,
    }
}

impl Waycore {
    /// Handles one input event from any backend.
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        match event {
            InputEvent::Keyboard { event } => self.on_key::<I>(event),
            InputEvent::PointerMotion { event } => self.on_pointer_motion::<I>(event),
            InputEvent::PointerMotionAbsolute { event } => self.on_pointer_motion_absolute::<I>(event),
            InputEvent::PointerButton { event } => self.on_pointer_button::<I>(event),
            InputEvent::PointerAxis { event } => self.on_pointer_axis::<I>(event),
            // Touch, tablets and gestures are post-MVP.
            _ => {}
        }
    }

    fn on_key<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        let time = event.time();
        let key_state = event.state();
        let code = event.key_code();

        // `input` updates the keymap state (modifiers, layout) and then calls
        // our filter. `Intercept` swallows the key, `Forward` sends it to the
        // focused client.
        keyboard.input::<(), _>(self, code, key_state, serial, time, |state, mods, keysym| {
            if key_state == KeyState::Released {
                if let Some(i) = state.suppressed_keys.iter().position(|&k| k == code.raw()) {
                    state.suppressed_keys.swap_remove(i);
                    return FilterResult::Intercept(());
                }
                return FilterResult::Forward;
            }
            if !state.backend.is_nested()
                && let Some(vt) = vt_for(&keysym.modified_syms())
            {
                state.backend.change_vt(vt);
                state.suppressed_keys.push(code.raw());
                return FilterResult::Intercept(());
            }
            // The key's unshifted symbol in the first Latin layout, so
            // bindings stay on the same physical keys with any layout.
            let Some(sym) = keysym.raw_latin_sym_or_raw_current_sym() else {
                return FilterResult::Forward;
            };
            let key = KeyEvent {
                name: xkb::keysym_get_name(sym),
                keysym: sym.raw(),
                mods: modifiers(mods),
                pressed: true,
            };
            match state.with_plugins(|host, world, commands| host.on_key(world, commands, &key)) {
                Flow::Consume => {
                    tracing::debug!(key = key.name, "key consumed by an input filter");
                    // The client must not see the release of a key whose
                    // press it never saw.
                    state.suppressed_keys.push(code.raw());
                    FilterResult::Intercept(())
                }
                Flow::Pass => FilterResult::Forward,
            }
        });
    }

    /// A mouse or touchpad moved (hardware): move the cursor by the delta,
    /// kept on the monitors, and tell apps that want raw motion (games).
    fn on_pointer_motion<I: InputBackend>(&mut self, event: I::PointerMotionEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = self.clamp_to_outputs(pointer.current_location() + event.delta());
        self.pointer_moved(location, event.time());
        let focus = self.surface_under(location);
        pointer.relative_motion(
            self,
            focus,
            &RelativeMotionEvent {
                delta: event.delta(),
                delta_unaccel: event.delta_unaccel(),
                time: event.time(),
            },
        );
        pointer.frame(self);
    }

    /// The nested window reports where the pointer is, as a fraction of the window.
    fn on_pointer_motion_absolute<I: InputBackend>(&mut self, event: I::PointerMotionAbsoluteEvent) {
        let Some(output) = self.space.outputs().next() else {
            return;
        };
        let Some(output_geo) = self.space.output_geometry(output) else {
            return;
        };
        let location = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
        self.pointer_moved(location, event.time());
        if let Some(pointer) = self.seat.get_pointer() {
            pointer.frame(self);
        }
    }

    /// Moves the cursor and updates pointer focus. The caller sends `frame`.
    fn pointer_moved(&mut self, location: Point<f64, Logical>, time: InputTime) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let under = self.under(location);
        if matches!(under, Some(Under::Decoration { .. })) && !pointer.is_grabbed() {
            // No client owns the pointer over a frame, so none will set the
            // cursor: show the default arrow instead of the last app's cursor.
            self.cursor_status = CursorImageStatus::default_named();
        }
        let focus = match under {
            Some(Under::Surface { surface, origin, .. } | Under::Layer { surface, origin, .. }) => {
                Some((surface, origin))
            }
            _ => None,
        };
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        // The cursor moved, so the screen changed.
        self.queue_redraw();
    }

    fn on_pointer_button<I: InputBackend>(&mut self, event: I::PointerButtonEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        let button = event.button_code();
        let button_state = event.state();
        let location = pointer.current_location();
        let forward = ButtonEvent {
            button,
            state: button_state,
            serial,
            time: event.time(),
        };

        match button_state {
            ButtonState::Pressed => {
                self.pointer_press = Some((button, location));
                if !pointer.is_grabbed() && self.handle_press(button, location, keyboard.modifier_state()) {
                    // Swallowed. If it started a grab (move, resize), the
                    // grab gets the press and, later, the release that ends it.
                    if pointer.is_grabbed() {
                        pointer.button(self, &forward);
                    } else {
                        self.suppressed_buttons.push(button);
                    }
                    pointer.frame(self);
                    return;
                }
            }
            ButtonState::Released => {
                if self.pointer_press.is_some_and(|(b, _)| b == button) {
                    self.pointer_press = None;
                }
                if let Some(i) = self.suppressed_buttons.iter().position(|&b| b == button) {
                    self.suppressed_buttons.swap_remove(i);
                    return;
                }
            }
        }
        pointer.button(self, &forward);
        pointer.frame(self);
    }

    /// Input filters, click-to-focus and decoration clicks for a button press.
    /// Returns `true` when the press must not reach a client.
    fn handle_press(
        &mut self,
        button: u32,
        location: smithay::utils::Point<f64, smithay::utils::Logical>,
        mods: ModifiersState,
    ) -> bool {
        let under = self.under(location);
        let window = under.as_ref().and_then(|u| u.window().cloned());

        let event = PointerEvent {
            button,
            pressed: true,
            mods: modifiers(&mods),
            position: waycore_api::Point::new(location.x as i32, location.y as i32),
            window: window.as_ref().and_then(window_id),
        };
        if self.with_plugins(|host, world, commands| host.on_pointer(world, commands, &event))
            == Flow::Consume
        {
            // Apply now, while the button is still held: an interactive move
            // must start its grab before the release arrives.
            self.apply_pending_commands();
            return true;
        }

        // A click on a layer surface (panel, launcher) focuses it if it
        // takes keys on demand, and leaves the windows alone. An exclusive
        // layer surface keeps the keyboard regardless.
        if let Some(Under::Layer { layer, .. }) = &under {
            let exclusive = self.exclusive_layer();
            if layer.can_receive_keyboard_focus() && exclusive.is_none_or(|e| &e == layer) {
                self.focus_layer(layer);
            }
            return false;
        }
        self.focus_window(window.as_ref());
        let Some(Under::Decoration { window, action }) = under else {
            return false;
        };
        match action {
            Some(DecoAction::Move) => self.start_move(&window, button, location),
            Some(DecoAction::Resize(edges)) => self.start_resize(&window, edges, button, location),
            Some(DecoAction::Close) => self.close_window(&window),
            Some(DecoAction::Minimize) => self.set_minimized(&window, true),
            Some(DecoAction::Maximize) => {
                if let Some(id) = window_id(&window) {
                    self.commands.push_back(waycore_api::Command::SetState(
                        id,
                        WindowStateChange::ToggleMaximize,
                    ));
                }
            }
            Some(DecoAction::Custom(region)) => {
                if let Some(id) = window_id(&window) {
                    self.plugins
                        .queue_event(PluginEvent::DecorationClicked { id, region });
                }
            }
            // The window menu is not implemented yet.
            _ => {}
        }
        // Frame pixels never pass clicks to the app.
        true
    }

    fn on_pointer_axis<I: InputBackend>(&mut self, event: I::PointerAxisEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let source = event.source();
        let mut frame = AxisFrame::new(event.time()).source(source);

        for axis in [Axis::Horizontal, Axis::Vertical] {
            // Mouse wheels report "v120" steps (120 = one notch); touchpads
            // report a continuous amount. One notch scrolls 15 units.
            let amount = event
                .amount(axis)
                .unwrap_or_else(|| event.amount_v120(axis).unwrap_or(0.0) * 15.0 / 120.0);
            if amount != 0.0 {
                frame = frame.value(axis, amount);
                if let Some(v120) = event.amount_v120(axis) {
                    frame = frame.v120(axis, v120 as i32);
                }
            }
            // A touchpad sends 0 when the fingers lift: tell the client to stop
            // kinetic scrolling.
            if source == AxisSource::Finger && event.amount(axis) == Some(0.0) {
                frame = frame.stop(axis);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt_keysyms() {
        let vt = |raw| vt_for(&[Keysym::new(raw)]);
        assert_eq!(vt(0x1008_FE01), Some(1));
        assert_eq!(vt(0x1008_FE0C), Some(12));
        assert_eq!(vt(0x1008_FE0D), None);
        assert_eq!(vt(0x61), None);
    }
}
