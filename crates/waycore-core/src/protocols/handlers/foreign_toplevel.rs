//! Foreign toplevels: how taskbars and window switchers see windows.
//!
//! A *foreign* toplevel is a window seen from another app. Two protocols:
//!
//! - **`ext_foreign_toplevel_list_v1`** (standard, read-only): a list of
//!   windows with their title and app id. Smithay implements it.
//! - **`zwlr_foreign_toplevel_manager_v1`** (wlroots): the same list plus
//!   state (activated, maximized), the monitors each window is on, and
//!   requests: activate, close, maximize. Waybar's taskbar and most docks
//!   use it. Smithay has no helper, so this file implements its server side.
//!
//! Both are kept in step with the windows by [`Waycore::sync_foreign_toplevels`],
//! once per event-loop iteration: it compares each window with what was last
//! sent and sends only the differences. Requests from taskbars become
//! ordinary [`Command`]s (decision: everything is a `Command`).
//!
//! Fullscreen requests are not yet supported.

use std::collections::HashMap;

use smithay::{
    desktop::Window,
    output::Output,
    reexports::{
        wayland_protocols_wlr::foreign_toplevel::v1::server::{
            zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
            zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
        },
    },
};
use waycore_api::{Command, WindowId, WindowStateChange};

use crate::{Waycore, compositor::windows::window_id, integration::plugins::toplevel_ids};

/// Version of `zwlr_foreign_toplevel_manager_v1` we implement.
const WLR_VERSION: u32 = 3;

/// What a taskbar knows about one window.
#[derive(Clone, PartialEq)]
struct Snapshot {
    title: String,
    app_id: String,
    activated: bool,
    maximized: bool,
    minimized: bool,
    outputs: Vec<Output>,
}

/// One window as published to taskbars.
struct Entry {
    snapshot: Snapshot,
    ext: ForeignToplevelHandle,
    /// One handle per bound wlr manager.
    wlr: Vec<ZwlrForeignToplevelHandleV1>,
}

/// Both protocols' state.
pub struct ForeignToplevels {
    ext: ForeignToplevelListState,
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    entries: HashMap<WindowId, Entry>,
}

impl ForeignToplevels {
    /// Creates both globals.
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<Waycore, ZwlrForeignToplevelManagerV1, _>(WLR_VERSION, ManagerGlobal);
        Self {
            ext: ForeignToplevelListState::new::<Waycore>(dh),
            managers: Vec::new(),
            entries: HashMap::new(),
        }
    }
}

impl ForeignToplevelListHandler for Waycore {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevels.ext
    }
}

impl Waycore {
    fn foreign_snapshot(&self, window: &Window, focused: Option<&Window>) -> Snapshot {
        let (app_id, title) = toplevel_ids(window);
        Snapshot {
            title,
            app_id,
            activated: focused == Some(window),
            maximized: window_id(window)
                .and_then(|id| self.windows.get(&id))
                .is_some_and(|m| m.maximized),
            minimized: self.minimized.iter().any(|(w, _)| w == window),
            outputs: self.space.outputs_for_element(window),
        }
    }

    /// Publishes new, changed and closed windows to taskbars.
    pub fn sync_foreign_toplevels(&mut self) {
        let focused = self.focused_window();
        let current: HashMap<WindowId, Snapshot> = self
            .space
            .elements()
            .chain(self.minimized.iter().map(|(w, _)| w))
            .filter_map(|w| Some((window_id(w)?, self.foreign_snapshot(w, focused.as_ref()))))
            .collect();
        let dh = self.display_handle.clone();
        let ft = &mut self.foreign_toplevels;

        // Closed windows.
        let gone: Vec<WindowId> = ft
            .entries
            .keys()
            .filter(|id| !current.contains_key(id))
            .copied()
            .collect();
        for id in gone {
            if let Some(entry) = ft.entries.remove(&id) {
                ft.ext.remove_toplevel(&entry.ext);
                for handle in entry.wlr {
                    handle.closed();
                }
            }
        }

        for (id, snapshot) in current {
            match ft.entries.get_mut(&id) {
                // A new window.
                None => {
                    let ext = ft
                        .ext
                        .new_toplevel::<Waycore>(snapshot.title.clone(), snapshot.app_id.clone());
                    let wlr = ft
                        .managers
                        .iter()
                        .filter_map(|m| announce(&dh, m, id, &snapshot))
                        .collect();
                    ft.entries.insert(id, Entry { snapshot, ext, wlr });
                }
                Some(entry) if entry.snapshot != snapshot => {
                    let old = std::mem::replace(&mut entry.snapshot, snapshot);
                    let new = &entry.snapshot;
                    if old.title != new.title || old.app_id != new.app_id {
                        if old.title != new.title {
                            entry.ext.send_title(&new.title);
                        }
                        if old.app_id != new.app_id {
                            entry.ext.send_app_id(&new.app_id);
                        }
                        entry.ext.send_done();
                    }
                    for handle in &entry.wlr {
                        send_changes(handle, Some(&old), new);
                    }
                }
                Some(_) => {}
            }
        }
    }
}

/// Creates a wlr handle for `id` on `manager`'s client and sends its full
/// state. `None` if the client is gone.
fn announce(
    dh: &DisplayHandle,
    manager: &ZwlrForeignToplevelManagerV1,
    id: WindowId,
    snapshot: &Snapshot,
) -> Option<ZwlrForeignToplevelHandleV1> {
    let client = manager.client()?;
    let handle = client
        .create_resource::<ZwlrForeignToplevelHandleV1, _, Waycore>(dh, manager.version(), HandleData(id))
        .ok()?;
    manager.toplevel(&handle);
    send_changes(&handle, None, snapshot);
    Some(handle)
}

/// Sends what differs between `old` (`None`: everything) and `new`, then
/// `done`.
fn send_changes(handle: &ZwlrForeignToplevelHandleV1, old: Option<&Snapshot>, new: &Snapshot) {
    let Some(client) = handle.client() else {
        return;
    };
    if old.is_none_or(|o| o.title != new.title) {
        handle.title(new.title.clone());
    }
    if old.is_none_or(|o| o.app_id != new.app_id) {
        handle.app_id(new.app_id.clone());
    }
    if old.is_none_or(|o| {
        (o.activated, o.maximized, o.minimized) != (new.activated, new.maximized, new.minimized)
    }) {
        use zwlr_foreign_toplevel_handle_v1::State;
        let states: Vec<u8> = [
            (new.maximized, State::Maximized),
            (new.minimized, State::Minimized),
            (new.activated, State::Activated),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .flat_map(|(_, s)| (s as u32).to_ne_bytes())
        .collect();
        handle.state(states);
    }
    let old_outputs: &[Output] = old.map(|o| o.outputs.as_slice()).unwrap_or_default();
    for output in new.outputs.iter().filter(|o| !old_outputs.contains(o)) {
        for wl_output in output.client_outputs(&client) {
            handle.output_enter(&wl_output);
        }
    }
    for output in old_outputs.iter().filter(|o| !new.outputs.contains(o)) {
        for wl_output in output.client_outputs(&client) {
            handle.output_leave(&wl_output);
        }
    }
    handle.done();
}

/// User data of the wlr manager global.
pub struct ManagerGlobal;
/// User data of a bound wlr manager.
pub struct ManagerData;
/// User data of a wlr handle: which window it stands for.
pub struct HandleData(WindowId);

impl GlobalDispatch2<ZwlrForeignToplevelManagerV1, Waycore> for ManagerGlobal {
    /// A taskbar bound the manager: tell it about every window.
    fn bind(
        &self,
        state: &mut Waycore,
        dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        data_init: &mut DataInit<'_, Waycore>,
    ) {
        let manager = data_init.init(resource, ManagerData);
        let ft = &mut state.foreign_toplevels;
        for (id, entry) in &mut ft.entries {
            if let Some(handle) = announce(dh, &manager, *id, &entry.snapshot) {
                entry.wlr.push(handle);
            }
        }
        ft.managers.push(manager);
    }
}

impl Dispatch2<ZwlrForeignToplevelManagerV1, Waycore> for ManagerData {
    fn request(
        &self,
        state: &mut Waycore,
        _client: &Client,
        resource: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Waycore>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            state.foreign_toplevels.managers.retain(|m| m != resource);
            resource.finished();
        }
    }

    fn destroyed(&self, state: &mut Waycore, _client: ClientId, resource: &ZwlrForeignToplevelManagerV1) {
        state.foreign_toplevels.managers.retain(|m| m != resource);
    }
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, Waycore> for HandleData {
    /// A taskbar asked something of a window: run it as a command.
    fn request(
        &self,
        state: &mut Waycore,
        _client: &Client,
        _resource: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Waycore>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Request;
        let id = self.0;
        let command = match request {
            Request::Activate { .. } => Command::Focus(id),
            Request::Close => Command::Close(id),
            Request::SetMinimized => Command::SetState(id, WindowStateChange::Minimize),
            Request::UnsetMinimized => Command::SetState(id, WindowStateChange::Unminimize),
            Request::SetMaximized => Command::SetState(id, WindowStateChange::Maximize),
            Request::UnsetMaximized => Command::SetState(id, WindowStateChange::Unmaximize),
            // Fullscreen is not supported; set_rectangle only
            // says where a minimize animation should go.
            other => {
                tracing::debug!(?other, "foreign-toplevel request not supported yet");
                return;
            }
        };
        state.commands.push_back(command);
    }

    fn destroyed(&self, state: &mut Waycore, _client: ClientId, resource: &ZwlrForeignToplevelHandleV1) {
        if let Some(entry) = state.foreign_toplevels.entries.get_mut(&self.0) {
            entry.wlr.retain(|h| h != resource);
        }
    }
}
