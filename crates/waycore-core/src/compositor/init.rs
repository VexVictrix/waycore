//! State construction and protocol-global initialization.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    time::Instant,
};

use crate::config::Config;
use anyhow::Context as _;
use smithay::{
    desktop::{PopupManager, Space},
    input::{Seat, SeatState, keyboard::XkbConfig, pointer::CursorImageStatus},
    reexports::{calloop::EventLoop, wayland_server::Display},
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
use waycore_plugins::PluginHost;

use crate::{
    Desktop, backend::Backend, integration::ipc::IpcServer, rendering::cursor::Cursor,
    rendering::decorations::DecoRasterizer, runtime::session::SessionEnv,
};

use crate::{Waycore, runtime::listener::init_wayland_listener};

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
    ) -> anyhow::Result<Self> {
        let dh = display.handle();
        let loop_handle = event_loop.handle();

        crate::protocols::handlers::screencopy::init(&dh);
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
        let foreign_toplevels = crate::protocols::handlers::foreign_toplevel::ForeignToplevels::new(&dh);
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
            x11_primary_connection: None,
            xdisplay: None,
            xwayland_restarts: 0,
            autostart_done: false,
            seat,
            space: Space::default(),
            unmapped: Vec::new(),
            minimized: Vec::new(),
            windows: HashMap::new(),
            popups: PopupManager::default(),
            cursor_status: CursorImageStatus::default_named(),
            cursor: Cursor::load(),
            backend,
            plugins: PluginHost::empty(),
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
            screencopy_requests: Vec::new(),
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
}
