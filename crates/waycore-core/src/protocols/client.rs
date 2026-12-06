//! Per-client Wayland bookkeeping and connection diagnostics.

use smithay::{
    reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason},
    wayland::compositor::CompositorClientState,
};

/// Per-client data. Smithay stores one instance for every connected client.
#[derive(Default)]
pub struct ClientState {
    /// Smithay's per-client bookkeeping for `wl_compositor`.
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, client_id: ClientId) {
        tracing::debug!(?client_id, "client connected");
    }

    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        tracing::debug!(?client_id, ?reason, "client disconnected");
    }
}
