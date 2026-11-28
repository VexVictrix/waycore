//! The [`Proxima`] state struct and the Wayland listening socket.

use std::{collections::VecDeque, ffi::OsString, sync::Arc, time::Instant};

use anyhow::Context as _;
use proxima_config::Config;
use proxima_plugin_api::{Command, WindowId};
use smithay::{
    desktop::{PopupManager, Space, Window, WindowSurfaceType},
    input::{Seat, SeatState, keyboard::XkbConfig, pointer::CursorImageStatus},
    reexports::{
        calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, generic::Generic},
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        dmabuf::DmabufState,
        output::OutputManagerState,
        selection::{data_device::DataDeviceState, primary_selection::PrimarySelectionState},
        shell::xdg::XdgShellState,
        shm::ShmState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
    },
};

use crate::{backend::Backend, cursor::Cursor, session::SessionEnv};

/// All compositor state, in one struct.
///
/// Everything runs on one thread inside the calloop event loop. Every event
/// source callback receives `&mut Proxima`, so no locks are needed. Never block
/// inside a callback: the whole session would freeze.
pub struct Proxima {
    /// When the compositor started. Frame callbacks report times relative to it.
    pub start_time: Instant,
    /// Name of our Wayland socket, e.g. `wayland-1`. Clients find it through
    /// the `WAYLAND_DISPLAY` environment variable.
    pub socket_name: OsString,
    /// Handle to the Wayland display: used to create globals and add clients.
    pub display_handle: DisplayHandle,
    /// Handle to the event loop: used to register new event sources later.
    pub loop_handle: LoopHandle<'static, Proxima>,
    /// Stops the event loop (used by `Command::Quit`).
    pub loop_signal: LoopSignal,
    pub config: Config,

    // One Smithay state object per advertised global. Creating the state
    // object is what advertises the protocol to clients.
    /// `wl_compositor` + `wl_subcompositor`: surfaces and sub-surfaces.
    pub compositor_state: CompositorState,
    /// `xdg_wm_base`: turns surfaces into windows (toplevels) and popups.
    pub xdg_shell_state: XdgShellState,
    /// `wl_shm`: buffers in shared CPU memory.
    pub shm_state: ShmState,
    /// `zxdg_output_manager_v1`: extra monitor info (logical position, name).
    /// `wl_output` globals themselves are created per monitor by the backend.
    pub output_manager_state: OutputManagerState,
    /// Bookkeeping behind `wl_seat`.
    pub seat_state: SeatState<Proxima>,
    /// `wl_data_device_manager`: clipboard and drag-and-drop.
    pub data_device_state: DataDeviceState,
    /// `zwp_primary_selection_device_manager_v1`: middle-click paste. `None`
    /// (no global at all) unless `clipboard.primary_selection = true`.
    pub primary_selection_state: Option<PrimarySelectionState>,
    /// `zwp_linux_dmabuf_v1`: buffers in GPU memory. The global itself is
    /// created by the backend, which knows the renderer's formats.
    pub dmabuf_state: DmabufState,
    /// `wp_viewporter`: lets a client scale or crop its buffer (video players).
    pub viewporter_state: ViewporterState,
    /// `xdg_activation_v1`: one app handing focus to another window.
    pub xdg_activation_state: XdgActivationState,

    // Desktop model
    /// The seat: one keyboard focus and one pointer, shared by all input devices.
    pub seat: Seat<Proxima>,
    /// All mapped windows, placed in one global coordinate plane, plus the
    /// outputs (monitors) that show parts of that plane.
    pub space: Space<Window>,
    /// Tracks popups (menus, tooltips) and which window they belong to.
    pub popups: PopupManager,
    /// What the client wants the pointer to look like (see `SeatHandler::cursor_image`).
    pub cursor_status: CursorImageStatus,
    /// The xcursor theme image used when no client cursor is set.
    pub cursor: Cursor,

    // Proxima-specific
    pub backend: Backend,
    /// Environment for spawned programs, and its export to D-Bus/systemd.
    pub session_env: SessionEnv,
    /// Commands waiting to be applied. Drained once per event-loop iteration.
    pub commands: VecDeque<Command>,
    /// Keys whose press we swallowed for a keybinding. Their release must be
    /// swallowed too, or the client would see a release without a press.
    pub suppressed_keys: Vec<u32>,
    /// Set when something on screen may have changed; the backend then
    /// schedules a frame. See [`Proxima::queue_redraw`].
    pub needs_redraw: bool,
    next_window_id: u64,
}

impl Proxima {
    /// Creates the state, advertises the M1 globals and starts listening for
    /// Wayland clients.
    pub fn new(
        event_loop: &mut EventLoop<'static, Self>,
        display: Display<Self>,
        backend: Backend,
        config: Config,
    ) -> anyhow::Result<Self> {
        let dh = display.handle();
        let loop_handle = event_loop.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        // The renderer always supports Argb8888 and Xrgb8888; no extra formats yet.
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        // Planned for M2, but pulled into M1: foot refuses to start without it.
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        // Decision 11: middle-click paste is off unless the config turns it on,
        // and then the global isn't even created.
        let primary_selection_state = config
            .clipboard
            .primary_selection
            .then(|| PrimarySelectionState::new::<Self>(&dh));
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(&dh);

        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "seat0");
        let kb = &config.input.keyboard;
        let xkb = XkbConfig {
            rules: &kb.xkb_rules,
            model: &kb.xkb_model,
            layout: &kb.xkb_layout,
            variant: &kb.xkb_variant,
            options: (!kb.xkb_options.is_empty()).then(|| kb.xkb_options.clone()),
        };
        if let Err(err) = seat.add_keyboard(xkb, kb.repeat_delay, kb.repeat_rate) {
            // A bad layout name must not stop the session: fall back to the default keymap.
            tracing::error!(
                ?err,
                "invalid keyboard layout in config; using the default keymap"
            );
            seat.add_keyboard(XkbConfig::default(), kb.repeat_delay, kb.repeat_rate)
                .context("failed to create even the default keymap")?;
        }
        seat.add_pointer();

        let socket_name = init_wayland_listener(display, &loop_handle)?;
        let session_env = SessionEnv::new(&socket_name);

        let mut state = Self {
            start_time: Instant::now(),
            socket_name,
            display_handle: dh,
            loop_handle,
            loop_signal: event_loop.get_signal(),
            config,
            compositor_state,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            dmabuf_state: DmabufState::new(),
            viewporter_state,
            xdg_activation_state,
            seat,
            space: Space::default(),
            popups: PopupManager::default(),
            cursor_status: CursorImageStatus::default_named(),
            cursor: Cursor::load(),
            backend,
            commands: VecDeque::new(),
            suppressed_keys: Vec::new(),
            needs_redraw: true,
            next_window_id: 1,
            session_env,
        };
        let Self {
            backend,
            display_handle,
            space,
            dmabuf_state,
            ..
        } = &mut state;
        backend.init_globals(display_handle, space, dmabuf_state);
        Ok(state)
    }

    /// Asks the event loop to stop after the current iteration.
    pub fn quit(&self) {
        tracing::info!("quitting");
        self.loop_signal.stop();
    }

    /// Notes that the screen needs repainting. Cheap; call it freely.
    ///
    /// The actual frame is scheduled once per event-loop iteration (see
    /// [`Proxima::on_loop_iteration`]), so many changes in one iteration still
    /// cost one frame.
    pub fn queue_redraw(&mut self) {
        self.needs_redraw = true;
    }

    /// Runs after every batch of events, before the event loop sleeps again.
    pub fn on_loop_iteration(&mut self) {
        self.apply_pending_commands();
        self.space.refresh();
        self.popups.cleanup();
        if std::mem::take(&mut self.needs_redraw) {
            self.backend.schedule_render();
        }
        if let Err(err) = self.display_handle.flush_clients() {
            tracing::warn!(?err, "failed to flush clients");
        }
    }

    /// Hands out the next [`WindowId`]. Ids are never reused.
    pub fn next_window_id(&mut self) -> WindowId {
        let id = WindowId(self.next_window_id);
        self.next_window_id += 1;
        id
    }

    /// Finds the mapped window whose toplevel is this surface.
    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
    }

    /// Finds a window by id.
    pub fn window_by_id(&self, id: WindowId) -> Option<Window> {
        self.space.elements().find(|w| window_id(w) == Some(id)).cloned()
    }

    /// The window that has keyboard focus, if any.
    pub fn focused_window(&self) -> Option<Window> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.window_for_surface(&focus)
    }

    /// The surface under a point in global coordinates, and that surface's
    /// origin in global coordinates (so `point - origin` is surface-local).
    pub fn surface_under(&self, point: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.space.element_under(point).and_then(|(window, location)| {
            window
                .surface_under(point - location.to_f64(), WindowSurfaceType::ALL)
                .map(|(surface, offset)| (surface, (offset + location).to_f64()))
        })
    }
}

/// The [`WindowId`] stored on a window when it was created.
pub fn window_id(window: &Window) -> Option<WindowId> {
    window.user_data().get::<WindowId>().copied()
}

/// Opens the Wayland socket and wires both it and the display into calloop.
///
/// Two event sources are involved:
/// 1. The *listening socket* accepts new connections. Each new connection is a
///    client, which we hand to the display together with its [`ClientState`].
/// 2. The *display* itself becomes readable when any connected client sends
///    requests. We then call `dispatch_clients`, which decodes the requests and
///    calls our handler methods.
fn init_wayland_listener(
    display: Display<Proxima>,
    loop_handle: &LoopHandle<'static, Proxima>,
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

    loop_handle
        .insert_source(
            Generic::new(display, Interest::READ, Mode::Level),
            |_, display, state| {
                // SAFETY: we never drop the display while the event loop runs.
                let display = unsafe { display.get_mut() };
                if let Err(err) = display.dispatch_clients(state) {
                    tracing::error!(?err, "failed to dispatch client requests");
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|err| anyhow::anyhow!("failed to register the Wayland display: {err}"))?;

    Ok(socket_name)
}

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
