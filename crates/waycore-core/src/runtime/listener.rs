//! Register the Wayland listening socket and display with the event loop.

use crate::{ClientState, Waycore};
use anyhow::Context as _;
use smithay::{
    reexports::{
        calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic},
        wayland_server::Display,
    },
    wayland::socket::ListeningSocketSource,
};
use std::{cell::RefCell, ffi::OsString, rc::Rc, sync::Arc};

/// Opens the Wayland socket and wires both it and the display into calloop.
///
/// Two event sources are involved:
/// 1. The *listening socket* accepts new connections. Each new connection is a
///    client, which we hand to the display together with its [`ClientState`].
/// 2. The *display* itself becomes readable when any connected client sends
///    requests. We then call `dispatch_clients`, which decodes the requests and
///    calls our handler methods.
pub(crate) fn init_wayland_listener(
    display: Rc<RefCell<Display<Waycore>>>,
    loop_handle: &LoopHandle<'static, Waycore>,
) -> anyhow::Result<OsString> {
    // Picks the first free name: wayland-1, wayland-2, ... in $XDG_RUNTIME_DIR.
    let listening_socket =
        ListeningSocketSource::new_auto().context("failed to create the Wayland socket")?;
    let socket_name = listening_socket.socket_name().to_os_string();

    loop_handle
        .insert_source(listening_socket, |client_stream, _, state| {
            if let Err(err) = state
                .display_handle
                .insert_client(client_stream, Arc::new(ClientState::default()))
            {
                // A client that fails to connect must never take the session down.
                tracing::warn!(?err, "failed to add a new client");
            }
        })
        .map_err(|err| anyhow::anyhow!("failed to register the Wayland socket: {err}"))?;

    // calloop watches the display's file descriptor; the display itself stays
    // shared so `on_loop_iteration` can dispatch too.
    let fd = display
        .borrow_mut()
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .context("failed to get the display's file descriptor")?;
    loop_handle
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            move |_, _, state| {
                if let Err(err) = display.borrow_mut().dispatch_clients(state) {
                    tracing::error!(?err, "failed to dispatch client requests");
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|err| anyhow::anyhow!("failed to register the Wayland display: {err}"))?;

    Ok(socket_name)
}
