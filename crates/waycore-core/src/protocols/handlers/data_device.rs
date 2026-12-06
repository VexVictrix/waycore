//! `wl_data_device_manager`: clipboard and drag-and-drop.
//!
//! Copy/paste on Wayland never passes the data through the compositor's
//! memory. The copying app offers a list of formats (MIME types); when another
//! app pastes, the compositor connects the two with a pipe and the data flows
//! directly between them. Smithay does that plumbing; we only decide who has
//! clipboard focus (the window with keyboard focus, see `SeatHandler`).

use smithay::{
    input::{
        Seat,
        dnd::{DnDGrab, DndGrabHandler, GrabType, Source},
        pointer::Focus,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::Serial,
    wayland::selection::{
        SelectionHandler, SelectionSource, SelectionTarget,
        data_device::{DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler},
        primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
    },
};

use crate::Waycore;

/// Smithay calls these when a *Wayland* app's selection changes, so the
/// X11 side (Xwayland's clipboard) can follow. See `xwayland.rs`.
impl SelectionHandler for Waycore {
    type SelectionUserData = ();

    fn new_selection(&mut self, target: SelectionTarget, source: Option<SelectionSource>, seat: Seat<Self>) {
        if target == SelectionTarget::Primary && !self.primary_selection_enabled && source.is_some() {
            // Smithay installs the selection after this callback, so clear it
            // at the next idle point rather than during the callback itself.
            self.loop_handle.insert_idle(move |state| {
                if !state.primary_selection_enabled {
                    smithay::wayland::selection::primary_selection::clear_primary_selection(
                        &state.display_handle,
                        &seat,
                    );
                }
            });
            return;
        }
        self.x11_new_selection(target, source.map(|s| s.mime_types()));
    }

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime_type: String,
        fd: std::os::unix::io::OwnedFd,
        _seat: Seat<Self>,
        _user_data: &(),
    ) {
        self.x11_send_selection(target, mime_type, fd);
    }
}

impl DataDeviceHandler for Waycore {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

/// Middle-click paste. Only reachable when the global exists, which is only
/// when `clipboard.primary_selection = true` (decision 11).
impl PrimarySelectionHandler for Waycore {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        // Smithay only calls this for clients bound to the global, and the
        // global is never created while the state is `None`.
        self.primary_selection_state
            .as_mut()
            .expect("primary selection used without its global")
    }
}

impl DndGrabHandler for Waycore {}

impl WaylandDndGrabHandler for Waycore {
    /// A client started dragging something (a file, some text).
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        match type_ {
            GrabType::Pointer => {
                let Some(pointer) = seat.get_pointer() else {
                    source.cancel();
                    return;
                };
                let Some(start_data) = pointer.grab_start_data() else {
                    source.cancel();
                    return;
                };
                // Like a move grab, a drag takes over the pointer until release.
                let grab = DnDGrab::new_pointer(&self.display_handle, start_data, source, seat);
                pointer.set_grab(self, grab, serial, Focus::Keep);
            }
            // No touch input yet.
            GrabType::Touch => source.cancel(),
        }
    }
}

/// `zwlr_data_control_manager_v1` and `ext_data_control_manager_v1`: let a
/// program read and set the clipboard without having focus. Clipboard
/// managers (history tools) and `wl-copy` / `wl-paste` use them. That makes
/// them privileged (any client could watch everything copied); with
/// permissions fully open (decision 8) every client gets them, but the
/// filter passed when creating them is where a permissions plugin would
/// step in.
///
/// Middle-click paste through data-control follows `primary_selection` as
/// it was at startup: the protocol decides when the global is created.
impl smithay::wayland::selection::wlr_data_control::DataControlHandler for Waycore {
    fn data_control_state(&mut self) -> &mut smithay::wayland::selection::wlr_data_control::DataControlState {
        &mut self.wlr_data_control_state
    }
}

impl smithay::wayland::selection::ext_data_control::DataControlHandler for Waycore {
    fn data_control_state(&mut self) -> &mut smithay::wayland::selection::ext_data_control::DataControlState {
        &mut self.ext_data_control_state
    }
}
