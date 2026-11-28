//! Input handling: from backend events to clients, grabs and commands.
//!
//! Every input event from any backend goes through
//! [`Proxima::process_input_event`]:
//!
//! - **Keys** first pass the keybinding filter. A matching combo becomes a
//!   [`Command`] and the client never sees the key. Everything else goes to
//!   the window with keyboard focus.
//! - **Pointer motion** moves the cursor and gives pointer focus to the
//!   surface under it.
//! - **Buttons**: a click focuses and raises the window under the cursor
//!   (click-to-focus). Mod+left-drag moves a window, Mod+right-drag resizes it.
//!
//! *Mod* is Super on real hardware. Nested inside another desktop it is Alt,
//! because host desktops (GNOME included) keep Super combos and Super+drag
//! for themselves.
//!
//! The hard-coded bindings move into the `keybinds` plugin in M3.

use proxima_plugin_api::{Command, WindowId};
use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent, KeyState,
        KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, ModifiersState},
        pointer::{AxisFrame, ButtonEvent, Focus, GrabStartData, MotionEvent},
    },
    utils::SERIAL_COUNTER,
};

use crate::{
    Proxima,
    backend::Backend,
    grabs::{Edges, MoveSurfaceGrab, ResizeSurfaceGrab},
    state::window_id,
};

/// Linux button codes (from `linux/input-event-codes.h`).
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// Which key acts as Mod for bindings and window dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKey {
    Super,
    Alt,
}

impl ModKey {
    fn is_held(self, mods: &ModifiersState) -> bool {
        match self {
            Self::Super => mods.logo,
            Self::Alt => mods.alt,
        }
    }
}

impl Backend {
    /// Mod is Alt when nested (the host keeps Super), Super on hardware.
    pub fn mod_key(&self) -> ModKey {
        match self {
            Self::Winit(_) => ModKey::Alt,
        }
    }
}

/// The M1 keybindings. Returns the command for a key press, if it is bound.
///
/// - Mod+Enter: open a terminal
/// - Mod+Q: close the focused window
/// - Mod+Shift+E: quit Proxima
///
/// `sym` is the key's *unshifted* symbol in the first Latin layout, so the
/// bindings stay on the same physical keys with any layout and with Shift.
pub fn keybinding(
    mod_key: ModKey,
    mods: &ModifiersState,
    sym: Keysym,
    focused: Option<WindowId>,
    terminal: &[String],
) -> Option<Command> {
    if !mod_key.is_held(mods) {
        return None;
    }
    match (mods.shift, sym) {
        (false, Keysym::Return) => Some(Command::Spawn {
            cmd: terminal.to_vec(),
            env: Vec::new(),
        }),
        (false, Keysym::q) => focused.map(Command::Close),
        (true, Keysym::e) => Some(Command::Quit),
        _ => None,
    }
}

impl Proxima {
    /// Handles one input event from any backend.
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        match event {
            InputEvent::Keyboard { event } => self.on_key::<I>(event),
            InputEvent::PointerMotionAbsolute { event } => self.on_pointer_motion_absolute::<I>(event),
            InputEvent::PointerButton { event } => self.on_pointer_button::<I>(event),
            InputEvent::PointerAxis { event } => self.on_pointer_axis::<I>(event),
            // Relative motion arrives with libinput (M4); touch, tablets and
            // gestures are post-MVP.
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
        let command = keyboard.input::<Option<Command>, _>(
            self,
            code,
            key_state,
            serial,
            time,
            |state, mods, keysym| {
                if key_state == KeyState::Released {
                    if let Some(i) = state.suppressed_keys.iter().position(|&k| k == code.raw()) {
                        state.suppressed_keys.swap_remove(i);
                        return FilterResult::Intercept(None);
                    }
                    return FilterResult::Forward;
                }
                let Some(sym) = keysym.raw_latin_sym_or_raw_current_sym() else {
                    return FilterResult::Forward;
                };
                let focused = state.focused_window().as_ref().and_then(window_id);
                match keybinding(
                    state.backend.mod_key(),
                    mods,
                    sym,
                    focused,
                    &state.config.programs.terminal,
                ) {
                    Some(command) => {
                        state.suppressed_keys.push(code.raw());
                        FilterResult::Intercept(Some(command))
                    }
                    None => FilterResult::Forward,
                }
            },
        );
        if let Some(Some(command)) = command {
            tracing::debug!(?command, "keybinding");
            self.commands.push_back(command);
        }
    }

    fn on_pointer_motion_absolute<I: InputBackend>(&mut self, event: I::PointerMotionAbsoluteEvent) {
        let Some(output) = self.space.outputs().next() else {
            return;
        };
        let Some(output_geo) = self.space.output_geometry(output) else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };

        // Absolute events come as a fraction of the window; scale to the output.
        let location = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
        let under = self.surface_under(location);
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time(),
            },
        );
        pointer.frame(self);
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

        if button_state == ButtonState::Pressed && !pointer.is_grabbed() {
            let under = self
                .space
                .element_under(location)
                .map(|(w, loc)| (w.clone(), loc));
            match under {
                Some((window, window_loc)) => {
                    self.focus_window(Some(&window));

                    let mod_held = self.backend.mod_key().is_held(&keyboard.modifier_state());
                    if mod_held && (button == BTN_LEFT || button == BTN_RIGHT) {
                        // Mod+drag: start the grab *before* forwarding the
                        // button, so the click goes to the grab, not the client.
                        let start_data = GrabStartData {
                            focus: None,
                            button,
                            location,
                        };
                        if button == BTN_LEFT {
                            let grab = MoveSurfaceGrab {
                                start_data,
                                window,
                                initial_window_location: window_loc,
                            };
                            pointer.set_grab(self, grab, serial, Focus::Clear);
                        } else {
                            // Resize from the corner nearest the pointer.
                            let size = window.geometry().size;
                            let local = location - window_loc.to_f64();
                            let left = local.x < f64::from(size.w) / 2.0;
                            let top = local.y < f64::from(size.h) / 2.0;
                            let edges = Edges {
                                top,
                                bottom: !top,
                                left,
                                right: !left,
                            };
                            let rect = smithay::utils::Rectangle::new(window_loc, size);
                            let grab = ResizeSurfaceGrab::start(start_data, window, edges, rect);
                            pointer.set_grab(self, grab, serial, Focus::Clear);
                        }
                    }
                }
                // Clicking the background unfocuses everything.
                None => self.focus_window(None),
            }
        }

        pointer.button(
            self,
            &ButtonEvent {
                button,
                state: button_state,
                serial,
                time: event.time(),
            },
        );
        pointer.frame(self);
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

    fn mods(alt: bool, logo: bool, shift: bool) -> ModifiersState {
        ModifiersState {
            alt,
            logo,
            shift,
            ..Default::default()
        }
    }

    const TERM: &[&str] = &["gnome-terminal"];

    fn bind(mod_key: ModKey, m: ModifiersState, sym: Keysym, focused: Option<WindowId>) -> Option<Command> {
        let term: Vec<String> = TERM.iter().map(|s| s.to_string()).collect();
        keybinding(mod_key, &m, sym, focused, &term)
    }

    #[test]
    fn mod_enter_spawns_terminal() {
        assert_eq!(
            bind(ModKey::Super, mods(false, true, false), Keysym::Return, None),
            Some(Command::Spawn {
                cmd: vec!["gnome-terminal".into()],
                env: vec![]
            })
        );
    }

    #[test]
    fn mod_q_closes_focused_window_only() {
        let id = WindowId(7);
        assert_eq!(
            bind(ModKey::Super, mods(false, true, false), Keysym::q, Some(id)),
            Some(Command::Close(id))
        );
        assert_eq!(
            bind(ModKey::Super, mods(false, true, false), Keysym::q, None),
            None
        );
    }

    #[test]
    fn mod_shift_e_quits_but_mod_e_does_not() {
        assert_eq!(
            bind(ModKey::Super, mods(false, true, true), Keysym::e, None),
            Some(Command::Quit)
        );
        assert_eq!(
            bind(ModKey::Super, mods(false, true, false), Keysym::e, None),
            None
        );
    }

    #[test]
    fn nested_mod_is_alt() {
        assert_eq!(
            bind(ModKey::Alt, mods(true, false, true), Keysym::e, None),
            Some(Command::Quit)
        );
        // Super does nothing when Alt is the Mod key.
        assert_eq!(bind(ModKey::Alt, mods(false, true, true), Keysym::e, None), None);
    }

    #[test]
    fn plain_keys_are_not_bound() {
        assert_eq!(
            bind(ModKey::Super, mods(false, false, false), Keysym::q, None),
            None
        );
        assert_eq!(
            bind(ModKey::Super, mods(false, false, false), Keysym::Escape, None),
            None
        );
    }
}
