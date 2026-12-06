//! The state shared by calloop callbacks and Smithay protocol handlers.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ffi::OsString,
    path::PathBuf,
    rc::Rc,
    time::Instant,
};

use crate::config::{Config, ConfigWatcher};
use smithay::{
    desktop::{LayerSurface, PopupManager, Space, Window},
    input::{Seat, SeatState, pointer::CursorImageStatus},
    reexports::{
        calloop::{LoopHandle, LoopSignal},
        wayland_server::{Display, DisplayHandle, backend::ClientId},
    },
    utils::{Logical, Point},
    wayland::{
        compositor::CompositorState,
        dmabuf::DmabufState,
        output::OutputManagerState,
        selection::{data_device::DataDeviceState, primary_selection::PrimarySelectionState},
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{XdgShellState, decoration::XdgDecorationState},
        },
        shm::ShmState,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
    },
};
use waycore_api::{Command, Rect, WindowId};
use waycore_plugins::PluginHost;

use crate::{
    Desktop, backend::Backend, integration::ipc::IpcServer, rendering::cursor::Cursor,
    rendering::decorations::DecoRasterizer, runtime::session::SessionEnv,
};

pub use super::windows::{WindowMeta, window_id};
pub use crate::input::hit_test::Under;
pub use crate::protocols::client::ClientState;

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
    pub foreign_toplevels: crate::protocols::handlers::foreign_toplevel::ForeignToplevels,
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
    pub x11_primary_connection: Option<Rc<smithay::reexports::x11rb::rust_connection::RustConnection>>,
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
    /// Hidden windows and their former content positions.
    pub minimized: Vec<(Window, Point<i32, Logical>)>,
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
    pub output_overrides: HashMap<String, crate::config::Output>,
    /// `waycorectl screenshot` requests waiting for the next frame: IPC
    /// client id and the PNG path.
    pub screenshot_requests: Vec<(u64, PathBuf)>,
    pub screencopy_requests: Vec<crate::protocols::handlers::screencopy::PendingCapture>,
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
    pub(super) next_window_id: u64,
}
