//! The IPC socket server (DESIGN.md section 6, "External API").
//!
//! A Unix socket speaking newline-delimited JSON; the message types live in
//! the `waycore-ipc` crate, shared with `waycorectl`. Everything runs on the
//! event loop: sockets are non-blocking, and calloop wakes us when one has
//! something to read. A client whose socket can't take a reply right away is
//! disconnected; the compositor never waits for an IPC client.

use std::{
    collections::HashMap,
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};

use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode, PostAction, RegistrationToken, generic::Generic,
};
use waycore_ipc::{Event, Query, Reply, Request, encode};

use crate::Waycore;

/// Longest request line we accept; a client sending more is disconnected.
const MAX_LINE: usize = 64 * 1024;

pub struct IpcServer {
    path: PathBuf,
    clients: HashMap<u64, Client>,
    next_id: u64,
}

struct Client {
    stream: UnixStream,
    /// Bytes read but not yet a complete line.
    buffer: Vec<u8>,
    /// Event names to forward; `Some(empty)` means all; `None` means not subscribed.
    subscriptions: Option<Vec<String>>,
    token: RegistrationToken,
}

impl IpcServer {
    /// Creates the socket and starts accepting clients. Failure is logged,
    /// not fatal: Waycore works without IPC.
    pub fn start(loop_handle: &LoopHandle<'static, Waycore>, wayland_display: &str) -> Option<Self> {
        let Some(path) = waycore_ipc::socket_path(wayland_display) else {
            tracing::warn!("XDG_RUNTIME_DIR is not set; no IPC socket");
            return None;
        };
        // The name contains our own, unique Wayland socket name, so a file
        // that already exists is left over from a crashed run.
        let _ = std::fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "can't create the IPC socket");
                return None;
            }
        };
        if let Err(err) = listener.set_nonblocking(true) {
            tracing::warn!(%err, "can't make the IPC socket non-blocking");
            return None;
        }
        let result = loop_handle.insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, state| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => state.ipc_accept(stream),
                        Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                        Err(err) => {
                            tracing::warn!(%err, "IPC accept failed");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        );
        if let Err(err) = result {
            tracing::warn!(%err, "can't register the IPC socket");
            return None;
        }
        tracing::info!(path = %path.display(), "IPC socket ready");
        Some(Self {
            path,
            clients: HashMap::new(),
            next_id: 1,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Sends a late reply. Errors are ignored: a client that went away is
    /// cleaned up when its socket reports the hang-up.
    pub fn reply(&mut self, id: u64, reply: &Reply) {
        if let Some(client) = self.clients.get_mut(&id) {
            let _ = client.stream.write_all(&encode(reply));
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Waycore {
    fn ipc_accept(&mut self, stream: UnixStream) {
        let Some(ipc) = &mut self.ipc else { return };
        let id = ipc.next_id;
        ipc.next_id += 1;
        let watched = match stream.set_nonblocking(true).and_then(|()| stream.try_clone()) {
            Ok(watched) => watched,
            Err(err) => {
                tracing::warn!(%err, "can't set up an IPC client");
                return;
            }
        };
        let token = match self.loop_handle.insert_source(
            Generic::new(watched, Interest::READ, Mode::Level),
            move |_, _, state| Ok(state.ipc_readable(id)),
        ) {
            Ok(token) => token,
            Err(err) => {
                tracing::warn!(%err, "can't register an IPC client");
                return;
            }
        };
        tracing::debug!(id, "IPC client connected");
        if let Some(ipc) = &mut self.ipc {
            ipc.clients.insert(
                id,
                Client {
                    stream,
                    buffer: Vec::new(),
                    subscriptions: None,
                    token,
                },
            );
        }
    }

    /// The client's socket has data (or was closed).
    fn ipc_readable(&mut self, id: u64) -> PostAction {
        let Some(client) = self.ipc.as_mut().and_then(|ipc| ipc.clients.get_mut(&id)) else {
            return PostAction::Remove;
        };
        let mut chunk = [0u8; 4096];
        let closed = loop {
            match client.stream.read(&mut chunk) {
                Ok(0) => break true,
                Ok(n) => client.buffer.extend_from_slice(&chunk[..n]),
                Err(err) if err.kind() == ErrorKind::WouldBlock => break false,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break true,
            }
        };
        let mut lines = Vec::new();
        while let Some(pos) = client.buffer.iter().position(|&b| b == b'\n') {
            lines.push(client.buffer.drain(..=pos).collect::<Vec<u8>>());
        }
        let too_long = client.buffer.len() > MAX_LINE;

        for line in lines {
            // `None`: the reply comes later (a screenshot after the next frame).
            let Some(reply) = self.ipc_handle(id, &line) else {
                continue;
            };
            let Some(client) = self.ipc.as_mut().and_then(|ipc| ipc.clients.get_mut(&id)) else {
                return PostAction::Remove;
            };
            if client.stream.write_all(&encode(&reply)).is_err() {
                self.ipc_forget(id);
                return PostAction::Remove;
            }
        }
        if closed || too_long {
            self.ipc_forget(id);
            return PostAction::Remove;
        }
        PostAction::Continue
    }

    /// Drops a client whose source the caller is removing itself.
    fn ipc_forget(&mut self, id: u64) {
        if let Some(ipc) = &mut self.ipc
            && ipc.clients.remove(&id).is_some()
        {
            tracing::debug!(id, "IPC client disconnected");
        }
    }

    fn ipc_handle(&mut self, id: u64, line: &[u8]) -> Option<Reply> {
        let request: Request = match serde_json::from_slice(line) {
            Ok(request) => request,
            Err(err) => return Some(Reply::Error(format!("bad request: {err}"))),
        };
        tracing::debug!(id, ?request, "IPC request");
        Some(match request {
            Request::Screenshot(path) => {
                self.screenshot_requests.push((id, path));
                self.queue_redraw();
                return None;
            }
            Request::Command(command) => {
                self.commands.push_back(command);
                Reply::Ok
            }
            Request::Subscribe(names) => {
                if let Some(client) = self.ipc.as_mut().and_then(|ipc| ipc.clients.get_mut(&id)) {
                    client.subscriptions = Some(names);
                }
                Reply::Ok
            }
            Request::Query(query) => match query {
                // Taskbars must retain hidden windows so they can restore them.
                // Plugin snapshots still contain only visible windows.
                Query::Windows => Reply::Windows(
                    self.space
                        .elements()
                        .chain(self.minimized.iter().map(|(window, _)| window))
                        .filter_map(|window| self.window_info(window))
                        .collect(),
                ),
                Query::Outputs => Reply::Outputs(self.output_infos()),
                Query::Focused => {
                    let world = self.world();
                    Reply::Focused(world.windows.into_iter().find(|w| Some(w.id) == world.focused))
                }
                Query::Plugins => Reply::Plugins(self.plugins.names()),
                Query::Version => Reply::Version(env!("CARGO_PKG_VERSION").into()),
            },
        })
    }

    /// Sends events to subscribed clients. Slow clients are disconnected.
    pub fn ipc_broadcast(&mut self, events: &[Event]) {
        let Some(ipc) = &mut self.ipc else { return };
        if events.is_empty() || ipc.clients.values().all(|c| c.subscriptions.is_none()) {
            return;
        }
        let mut dead = Vec::new();
        for (id, client) in &mut ipc.clients {
            let Some(subs) = &client.subscriptions else {
                continue;
            };
            for event in events {
                if !subs.is_empty() && !subs.iter().any(|s| s == event.name()) {
                    continue;
                }
                if client
                    .stream
                    .write_all(&encode(&Reply::Event(event.clone())))
                    .is_err()
                {
                    dead.push(*id);
                    break;
                }
            }
        }
        for id in dead {
            if let Some(client) = ipc.clients.remove(&id) {
                tracing::debug!(id, "IPC client too slow or gone; disconnected");
                self.loop_handle.remove(client.token);
            }
        }
    }
}
