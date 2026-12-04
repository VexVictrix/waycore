//! The [`Waycore`] state struct and the Wayland listening socket.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::OsString,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use anyhow::Context as _;
use smithay::wayland::seat::WaylandFocus as _;
use smithay::{
    desktop::{LayerSurface, PopupManager, Space, Window, WindowSurfaceType, layer_map_for_output},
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
        shell::{
            wlr_layer::{Layer, WlrLayerShellState},
            xdg::{XdgShellState, decoration::XdgDecorationState},
        },
        shm::ShmState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
    },
};
use waycore_config::{Config, ConfigWatcher};
use waycore_plugin_api::{Command, DecoAction, DecoMode, Insets, Rect, WindowId};
use waycore_plugin_host::{PluginHost, Registry};

use crate::{
    Desktop, backend::Backend, cursor::Cursor, decorations::DecoRasterizer, decorations::Decoration,
    focus::KeyboardFocusTarget, ipc::IpcServer, session::SessionEnv,
};

/// What the core remembers about each window, beyond Smithay's `Window`.
#[derive(Default)]
pub struct WindowMeta {
    /// On screen (first buffer committed and placed by the WM).
    pub mapped: bool,
    /// The client created an xdg-decoration object, i.e. it can do SSD.
    pub has_deco_object: bool,
    /// The mode the client asked for, if any.
    pub client_deco_pref: Option<DecoMode>,
    /// The drawn frame, while the window uses server-side decorations.
    pub decoration: Option<Decoration>,
    pub maximized: bool,
    /// X11 windows only: the decorator chose server-side decorations.
    pub x11_ssd: bool,
    /// Asked to be maximized before it was mapped.
    pub maximize_on_map: bool,
    /// The frame before maximizing, to restore it.
    pub restore: Option<Rect>,
    /// Last values reported to plugins, to detect changes.
    pub app_id: String,
    pub title: String,
}

/// What is under a point on screen.
pub enum Under {
    /// A client surface; `origin` is that surface's position in global
    /// coordinates (so `point - origin` is surface-local).
    Surface {
        window: Window,
        surface: WlSurface,
        origin: Point<f64, Logical>,
    },
    /// A server-side decoration. `action` is `None` on frame pixels without
    /// a region: they still block the click from reaching windows below.
    Decoration {
        window: Window,
        action: Option<DecoAction>,
    },
    /// A layer-shell surface (panel, wallpaper, launcher, overlay) or one of
    /// its popups. `origin` as for `Surface`.
    Layer {
        layer: LayerSurface,
        surface: WlSurface,
        origin: Point<f64, Logical>,
    },
}

impl Under {
    /// The window under the point; `None` over a layer surface.
    pub fn window(&self) -> Option<&Window> {
        match self {
            Self::Surface { window, .. } | Self::Decoration { window, .. } => Some(window),
            Self::Layer { .. } => None,
        }
    }
}

/// All compositor state, in one struct.
///
/// Everything runs on one thread inside the calloop event loop. Every event
/// source callback receives `&mut Waycore`, so no locks are needed. Never block
/// inside a callback: the whole session would freeze.
pub struct Waycore {
    /// When the compositor started. Frame callbacks report times relative to it.
    pub start_time: Instant,
    /// Name of our Wayland socket, e.g. `wayland-1`. Clients find it through
    /// the `WAYLAND_DISPLAY` environment variable.
    pub socket_name: OsString,
    /// Handle to the Wayland display: used to create globals and add clients.
    pub display_handle: DisplayHandle,
    /// The display itself, shared with its event source. Used directly only
    /// to clean up clients we killed (see [`Waycore::killed_clients`]).
    pub display: Rc<RefCell<Display<Waycore>>>,
    /// Clients disconnected by `Command::Kill`. Their windows are destroyed
    /// only when the display next processes them, which otherwise waits
    /// until some client sends something; we do it at the end of the iteration.
    pub killed_clients: Vec<ClientId>,
    /// Handle to the event loop: used to register new event sources later.
    pub loop_handle: LoopHandle<'static, Waycore>,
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
    pub seat_state: SeatState<Waycore>,
    /// `wl_data_device_manager`: clipboard and drag-and-drop.
    pub data_device_state: DataDeviceState,
    /// `zwp_primary_selection_device_manager_v1`: middle-click paste. `None`
    /// (no global at all) until `clipboard.primary_selection = true`. Once
    /// created it stays, so apps that bound it never hit a missing state;
    /// turning the option off disables the global instead.
    pub primary_selection_state: Option<PrimarySelectionState>,
    /// Whether middle-click paste is on right now (see `set_primary_selection`).
    pub primary_selection_enabled: bool,
    /// `zwp_linux_dmabuf_v1`: buffers in GPU memory. The global itself is
    /// created by the backend, which knows the renderer's formats.
    pub dmabuf_state: DmabufState,
    /// `wp_viewporter`: lets a client scale or crop its buffer (video players).
    pub viewporter_state: ViewporterState,
    /// `xdg_activation_v1`: one app handing focus to another window.
    pub xdg_activation_state: XdgActivationState,
    /// `zxdg_decoration_manager_v1`: agreeing who draws the title bar.
    pub xdg_decoration_state: XdgDecorationState,
    /// `xwayland_shell_v1`: lets Xwayland tell us which Wayland surface
    /// belongs to which X11 window.
    pub xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,
    /// `wp_cursor_shape_manager_v1`: apps ask for a named cursor (`text`,
    /// `pointer`, resize arrows) instead of drawing one; see `cursor.rs`.
    pub cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState,
    /// `zwlr_data_control_manager_v1` / `ext_data_control_manager_v1`:
    /// clipboard managers and `wl-copy`/`wl-paste` (`handlers/data_device.rs`).
    pub wlr_data_control_state: smithay::wayland::selection::wlr_data_control::DataControlState,
    pub ext_data_control_state: smithay::wayland::selection::ext_data_control::DataControlState,
    /// `wp_presentation`: tells apps when their frames reached the screen
    /// (see `render::presentation_feedback`).
    pub presentation_state: smithay::wayland::presentation::PresentationState,
    /// The monotonic clock presentation times are measured on.
    pub clock: smithay::utils::Clock<smithay::utils::Monotonic>,
    /// `ext_foreign_toplevel_list_v1` and `zwlr_foreign_toplevel_manager_v1`:
    /// the window list taskbars see (`handlers/foreign_toplevel.rs`).
    pub foreign_toplevels: crate::handlers::foreign_toplevel::ForeignToplevels,
    /// `zwlr_layer_shell_v1`: panels, wallpapers, launchers, overlays
    /// (see `handlers/layer_shell.rs`).
    pub layer_shell_state: WlrLayerShellState,
    /// The layer surface we gave keyboard focus to (a launcher, a lock-like
    /// overlay), so focus can go back to a window when it closes.
    pub layer_focus: Option<LayerSurface>,
    /// Each output's work area (global coordinates) as last seen, by output
    /// name: what's left after panels reserve their exclusive zones.
    pub work_areas: HashMap<String, Rect>,
    /// The X11 window manager, while Xwayland runs.
    pub xwm: Option<smithay::xwayland::X11Wm>,
    /// Xwayland's display number (`DISPLAY=:N`), while it runs.
    pub xdisplay: Option<u32>,
    /// How often Xwayland was restarted after crashing.
    pub xwayland_restarts: u32,
    /// Autostart ran (it waits for Xwayland, see `start_xwayland`).
    pub autostart_done: bool,

    // Desktop model
    /// The seat: one keyboard focus and one pointer, shared by all input devices.
    pub seat: Seat<Waycore>,
    /// All mapped windows, placed in one global coordinate plane, plus the
    /// outputs (monitors) that show parts of that plane.
    pub space: Space<Window>,
    /// Windows that exist but aren't on screen yet (no buffer committed).
    /// They join `space` when the WM plugin has placed them.
    pub unmapped: Vec<Window>,
    /// Per-window data, by id.
    pub windows: HashMap<WindowId, WindowMeta>,
    /// Tracks popups (menus, tooltips) and which window they belong to.
    pub popups: PopupManager,
    /// What the client wants the pointer to look like (see `SeatHandler::cursor_image`).
    pub cursor_status: CursorImageStatus,
    /// The xcursor theme image used when no client cursor is set.
    pub cursor: Cursor,

    // Waycore-specific
    pub backend: Backend,
    /// The plugins chosen in config (window manager, decorator, keybinds...).
    pub plugins: PluginHost,
    /// Every plugin Waycore knows, to (re)load the chosen ones.
    pub registry: Registry,
    /// The desktop running on Waycore: its names and config defaults.
    pub desktop: Desktop,
    /// The config file, for reloading. `None` without XDG_CONFIG_HOME/HOME.
    pub config_path: Option<PathBuf>,
    /// Watches `config_path` for live reload.
    pub config_watcher: Option<ConfigWatcher>,
    /// The event-loop source that receives `config_watcher`'s events.
    pub config_watch_source: Option<smithay::reexports::calloop::RegistrationToken>,
    /// A reload is scheduled (debounces the several events one save causes).
    pub reload_pending: bool,
    /// Turns decoration primitives into pixels.
    pub deco_rasterizer: DecoRasterizer,
    /// The IPC socket, if it could be created.
    pub ipc: Option<IpcServer>,
    /// The focused window as last reported to plugins.
    pub last_focus: Option<WindowId>,
    /// The pointer button held right now and where it went down. Interactive
    /// move/resize commands start grabs from it.
    pub pointer_press: Option<(u32, Point<f64, Logical>)>,
    /// Monitor settings set by `Command::SetOutputConfig`, by output name.
    /// They win over the config file until it's reloaded.
    pub output_overrides: HashMap<String, waycore_config::Output>,
    /// `waycorectl screenshot` requests waiting for the next frame: IPC
    /// client id and the PNG path.
    pub screenshot_requests: Vec<(u64, PathBuf)>,
    /// Buttons whose press we swallowed (a decoration click, an input filter);
    /// their release is swallowed too.
    pub suppressed_buttons: Vec<u32>,
    /// Environment for spawned programs, and its export to D-Bus/systemd.
    pub session_env: SessionEnv,
    /// Commands waiting to be applied. Drained once per event-loop iteration.
    pub commands: VecDeque<Command>,
    /// Keys whose press we swallowed for a keybinding. Their release must be
    /// swallowed too, or the client would see a release without a press.
    pub suppressed_keys: Vec<u32>,
    /// Set when something on screen may have changed; the backend then
    /// schedules a frame. See [`Waycore::queue_redraw`].
    pub needs_redraw: bool,
    next_window_id: u64,
}

impl Waycore {
    /// Creates the state, advertises the M1 globals and starts listening for
    /// Wayland clients.
    pub fn new(
        event_loop: &mut EventLoop<'static, Self>,
        display: Display<Self>,
        backend: Backend,
        desktop: Desktop,
        config: Config,
        config_path: Option<PathBuf>,
        registry: Registry,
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
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        let xwayland_shell_state = smithay::wayland::xwayland_shell::XWaylandShellState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(&dh);
        let foreign_toplevels = crate::handlers::foreign_toplevel::ForeignToplevels::new(&dh);
        let clock = smithay::utils::Clock::<smithay::utils::Monotonic>::new();
        let presentation_state =
            smithay::wayland::presentation::PresentationState::new::<Self>(&dh, clock.id() as u32);
        let cursor_shape_state = smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(&dh);
        let wlr_data_control_state = smithay::wayland::selection::wlr_data_control::DataControlState::new::<
            Self,
            _,
        >(&dh, primary_selection_state.as_ref(), |_| true);
        let ext_data_control_state = smithay::wayland::selection::ext_data_control::DataControlState::new::<
            Self,
            _,
        >(&dh, primary_selection_state.as_ref(), |_| true);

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

        let display = Rc::new(RefCell::new(display));
        let socket_name = init_wayland_listener(display.clone(), &loop_handle)?;
        let mut session_env = SessionEnv::new(&socket_name, &desktop);
        let ipc = IpcServer::start(&loop_handle, &socket_name.to_string_lossy());
        if let Some(ipc) = &ipc {
            session_env.add(waycore_ipc::SOCKET_ENV, &ipc.path().to_string_lossy());
        }

        let mut state = Self {
            start_time: Instant::now(),
            socket_name,
            display_handle: dh,
            display,
            killed_clients: Vec::new(),
            loop_handle,
            loop_signal: event_loop.get_signal(),
            config,
            compositor_state,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_enabled: primary_selection_state.is_some(),
            primary_selection_state,
            dmabuf_state: DmabufState::new(),
            viewporter_state,
            xdg_activation_state,
            xdg_decoration_state,
            xwayland_shell_state,
            layer_shell_state,
            foreign_toplevels,
            presentation_state,
            clock,
            cursor_shape_state,
            wlr_data_control_state,
            ext_data_control_state,
            layer_focus: None,
            work_areas: HashMap::new(),
            xwm: None,
            xdisplay: None,
            xwayland_restarts: 0,
            autostart_done: false,
            seat,
            space: Space::default(),
            unmapped: Vec::new(),
            windows: HashMap::new(),
            popups: PopupManager::default(),
            cursor_status: CursorImageStatus::default_named(),
            cursor: Cursor::load(),
            backend,
            plugins: PluginHost::empty(),
            registry,
            desktop,
            config_path,
            config_watcher: None,
            config_watch_source: None,
            reload_pending: false,
            deco_rasterizer: DecoRasterizer::default(),
            ipc,
            last_focus: None,
            pointer_press: None,
            suppressed_buttons: Vec::new(),
            screenshot_requests: Vec::new(),
            output_overrides: HashMap::new(),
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
    /// [`Waycore::on_loop_iteration`]), so many changes in one iteration still
    /// cost one frame.
    pub fn queue_redraw(&mut self) {
        self.needs_redraw = true;
    }

    /// Runs after every batch of events, before the event loop sleeps again.
    pub fn on_loop_iteration(&mut self) {
        // Commands can cause events, and plugins react to events with more
        // commands. A few rounds settle that; a plugin ping-ponging forever
        // just continues next iteration instead of freezing the loop.
        for _ in 0..4 {
            self.apply_pending_commands();
            if !self.plugins.has_events() {
                break;
            }
            self.dispatch_plugin_events();
        }
        if !self.killed_clients.is_empty() {
            // We're not inside a dispatch here (this runs after all event
            // sources), so the display isn't borrowed elsewhere.
            let display = self.display.clone();
            for client in std::mem::take(&mut self.killed_clients) {
                // Runs the killed client's destructors (toplevel_destroyed, ...).
                let _ = display
                    .borrow_mut()
                    .backend()
                    .dispatch_single_client(self, client);
            }
        }
        self.space.refresh();
        self.popups.cleanup();
        self.refresh_layers();
        self.sync_foreign_toplevels();
        self.refresh_decorations();
        if std::mem::take(&mut self.needs_redraw) {
            self.schedule_render();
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

    /// Finds the window (mapped or not, Wayland or X11) whose main surface
    /// is this one. Override-redirect X11 windows (menus) are skipped.
    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .chain(&self.unmapped)
            .filter(|w| window_id(w).is_some())
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
    }

    /// Finds the window for an X11 surface, override-redirect ones included.
    pub fn window_for_x11(&self, x11: &smithay::xwayland::X11Surface) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.x11_surface() == Some(x11))
            .cloned()
    }

    /// Finds a mapped window by id.
    pub fn window_by_id(&self, id: WindowId) -> Option<Window> {
        self.space.elements().find(|w| window_id(w) == Some(id)).cloned()
    }

    /// Whether the window currently uses server-side decorations: the client
    /// acked a configure with mode `ServerSide` and a decorator is loaded.
    pub fn is_ssd(&self, window: &Window) -> bool {
        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
        if !self.plugins.has_decorator() {
            return false;
        }
        if window.x11_surface().is_some() {
            // X11 has no negotiation: the decorator decided when it mapped.
            return window_id(window)
                .and_then(|id| self.windows.get(&id))
                .is_some_and(|m| m.x11_ssd);
        }
        window.toplevel().is_some_and(|t| {
            t.with_committed_state(|s| s.and_then(|s| s.decoration_mode)) == Some(Mode::ServerSide)
        })
    }

    /// The decoration insets of a window (zero without server-side decorations).
    pub fn insets(&self, window: &Window) -> Insets {
        window_id(window)
            .and_then(|id| self.windows.get(&id))
            .and_then(|m| m.decoration.as_ref())
            .map(|d| d.layout.insets)
            .unwrap_or(Insets::ZERO)
    }

    /// The content rectangle of a mapped window, global coordinates.
    pub fn content_rect(&self, window: &Window) -> Option<Rect> {
        let loc = self.space.element_location(window)?;
        let size = window.geometry().size;
        Some(Rect::new(loc.x, loc.y, size.w, size.h))
    }

    /// The frame rectangle (content plus decorations) of a mapped window.
    pub fn frame_rect(&self, window: &Window) -> Option<Rect> {
        Some(self.insets(window).grow(self.content_rect(window)?))
    }

    /// What is under a point: a client surface, a decoration, or nothing.
    ///
    /// Windows are checked top to bottom, each first by its surfaces (popups
    /// included) and then by its frame, so a window's title bar correctly
    /// covers the windows below it.
    pub fn under(&self, point: Point<f64, Logical>) -> Option<Under> {
        // Front to back: overlay and top layers, windows, then bottom and
        // background layers (the same order as rendering).
        if let Some(under) = self.layer_under(point, &[Layer::Overlay, Layer::Top]) {
            return Some(under);
        }
        self.window_under(point)
            .or_else(|| self.layer_under(point, &[Layer::Bottom, Layer::Background]))
    }

    /// The layer surface under `point` among `layers` (in that order). A
    /// surface whose input region excludes the point (a click-through
    /// overlay) is skipped, so the click reaches what's below.
    fn layer_under(&self, point: Point<f64, Logical>, layers: &[Layer]) -> Option<Under> {
        let output = self.space.output_under(point).next()?;
        let output_loc = self.space.output_geometry(output)?.loc;
        let map = layer_map_for_output(output);
        let local = point - output_loc.to_f64();
        for &kind in layers {
            // Later-mapped surfaces of one layer are drawn on top.
            for layer in map.layers_on(kind).rev() {
                let Some(geo) = map.layer_geometry(layer) else {
                    continue;
                };
                if let Some((surface, offset)) =
                    layer.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)
                {
                    return Some(Under::Layer {
                        layer: layer.clone(),
                        surface,
                        origin: (offset + geo.loc + output_loc).to_f64(),
                    });
                }
            }
        }
        None
    }

    /// The window (or its frame) under `point`.
    fn window_under(&self, point: Point<f64, Logical>) -> Option<Under> {
        for window in self.space.elements().rev() {
            let Some(loc) = self.space.element_location(window) else {
                continue;
            };
            let render_loc = loc - window.geometry().loc;
            if let Some((surface, offset)) =
                window.surface_under(point - render_loc.to_f64(), WindowSurfaceType::ALL)
            {
                return Some(Under::Surface {
                    window: window.clone(),
                    surface,
                    origin: (offset + render_loc).to_f64(),
                });
            }
            let Some(deco) = window_id(window)
                .and_then(|id| self.windows.get(&id))
                .and_then(|m| m.decoration.as_ref())
            else {
                continue;
            };
            let Some(frame) = self.frame_rect(window) else {
                continue;
            };
            let p = waycore_plugin_api::Point::new(point.x.floor() as i32, point.y.floor() as i32);
            if frame.contains(p) {
                let local = waycore_plugin_api::Point::new(p.x - frame.x, p.y - frame.y);
                return Some(Under::Decoration {
                    window: window.clone(),
                    action: deco.layout.action_at(local),
                });
            }
        }
        None
    }

    /// The window that has keyboard focus, if any.
    pub fn focused_window(&self) -> Option<Window> {
        match self.seat.get_keyboard()?.current_focus()? {
            KeyboardFocusTarget::Surface(surface) => self.window_for_surface(&surface),
            KeyboardFocusTarget::X11(x11) => self.window_for_x11(&x11),
        }
    }

    /// The client surface under a point (for pointer focus), and its origin
    /// in global coordinates. `None` over decorations and the background.
    pub fn surface_under(&self, point: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        match self.under(point)? {
            Under::Surface { surface, origin, .. } | Under::Layer { surface, origin, .. } => {
                Some((surface, origin))
            }
            Under::Decoration { .. } => None,
        }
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
