//! `wl_compositor`, `wl_subcompositor` and `wl_shm`.
//!
//! A *commit* is the moment a client says "apply everything I sent for this
//! surface": the new buffer, damage, size. Nearly everything that changes on
//! screen starts here.

use smithay::{
    backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state},
    desktop::PopupKind,
    reexports::wayland_server::{
        Client,
        protocol::{wl_buffer, wl_surface::WlSurface},
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState, get_parent, is_sync_subsurface,
            with_states,
        },
        shell::xdg::XdgToplevelSurfaceData,
        shm::{ShmHandler, ShmState},
    },
};

use crate::{ClientState, Waycore, compositor::windows::window_id, input::grabs::resize_grab};

impl CompositorHandler for Waycore {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Xwayland is inserted by Smithay with its own client data.
        if let Some(xwayland) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &xwayland.compositor_state;
        }
        &client
            .get_data::<ClientState>()
            .expect("every other client is inserted with ClientState")
            .compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        // Keep track of the newly attached buffer so the renderer can import it.
        on_commit_buffer_handler::<Self>(surface);

        // A synchronized subsurface applies its state together with its parent,
        // so only act when the whole tree is committed.
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self.window_for_surface(&root) {
                // Lets the Window refresh its cached size and geometry.
                window.on_commit();
            }
        }

        self.handle_xdg_commit(surface);
        self.handle_layer_commit(surface);
        resize_grab::handle_commit(&mut self.space, surface);
        self.queue_redraw();
    }
}

impl Waycore {
    /// The xdg-shell part of a commit.
    ///
    /// A new window or popup first commits *without* a buffer. That commit asks
    /// "what size should I be?", and the compositor must answer with an initial
    /// `configure`. Only after the client acks it and commits a buffer does the
    /// window appear ("map").
    fn handle_xdg_commit(&mut self, surface: &WlSurface) {
        if let Some(window) = self.window_for_surface(surface)
            && let Some(toplevel) = window.toplevel()
            && !toplevel.is_initial_configure_sent()
        {
            // By now the client has sent its app_id and title (they come before
            // the first commit), so this is the first moment worth logging.
            let (app_id, title) = with_states(surface, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .and_then(|data| data.lock().ok())
                    .map(|data| (data.app_id.clone(), data.title.clone()))
                    .unwrap_or_default()
            });
            let id = window_id(&window);
            tracing::info!(?id, ?app_id, ?title, "window opened");
            // No size: let the client pick its own. The WM places the window
            // once it has a buffer (and so a size), and may resize it then.
            toplevel.send_configure();
        }

        // The first commit with a buffer: the window can appear.
        if let Some(window) = self
            .unmapped
            .iter()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
            && window.toplevel().is_some_and(|t| t.is_initial_configure_sent())
            && with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false)
        {
            self.map_new_window(window);
        }

        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
            && let Err(err) = popup.send_configure()
        {
            tracing::warn!(?err, "failed to send the initial popup configure");
        }
    }
}

impl BufferHandler for Waycore {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Waycore {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}
