use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

use anyhow::{Context, Result, bail};
use gtk::{gdk, glib, prelude::*};
use gtk_layer_shell::{KeyboardMode, Layer, LayerShell};
use wry::{NewWindowResponse, WebView, WebViewBuilder, WebViewBuilderExtUnix};

use crate::{
    assets::{Assets, allowed_navigation},
    bridge::{Bridge, Call, Sender, socket_path},
};

/// The screen edge occupied by a taskbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// How a webview is placed relative to normal application windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceRole {
    /// Fills the monitor behind windows, without taking keyboard focus.
    Desktop,
    /// Reserves `size` logical pixels along an edge of the monitor.
    Taskbar { edge: Edge, size: i32 },
}

/// One frontend, replicated on each connected monitor.
#[derive(Debug, Clone)]
pub struct Surface {
    entry: PathBuf,
    role: SurfaceRole,
    namespace: String,
    transparent: bool,
    devtools: bool,
}

impl Surface {
    /// Load an HTML entry file as the desktop background.
    pub fn desktop(entry: impl Into<PathBuf>) -> Self {
        Self::new(entry.into(), SurfaceRole::Desktop, "waycore-web-desktop")
    }

    /// Load a taskbar; `size` is its height (top/bottom) or width (left/right).
    pub fn taskbar(entry: impl Into<PathBuf>, edge: Edge, size: i32) -> Self {
        Self::new(
            entry.into(),
            SurfaceRole::Taskbar { edge, size },
            "waycore-web-taskbar",
        )
    }

    fn new(entry: PathBuf, role: SurfaceRole, namespace: &str) -> Self {
        Self {
            entry,
            role,
            namespace: namespace.into(),
            transparent: false,
            devtools: false,
        }
    }

    /// Name reported to layer-shell; use your project's own prefix.
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }
    /// Enable transparent page backgrounds. This does not make input click through.
    pub fn transparent(mut self, enabled: bool) -> Self {
        self.transparent = enabled;
        self
    }
    /// Enable WebKit developer tools for frontend debugging.
    pub fn devtools(mut self, enabled: bool) -> Self {
        self.devtools = enabled;
        self
    }
}

/// Hosts desktop UI in its own GTK/WebKit process.
#[derive(Default)]
pub struct Shell {
    surfaces: Vec<Surface>,
    socket: Option<PathBuf>,
}

impl Shell {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_surface(mut self, surface: Surface) -> Self {
        self.surfaces.push(surface);
        self
    }
    /// Override IPC socket discovery (`WAYCORE_SOCKET`, then `WAYLAND_DISPLAY`).
    pub fn socket_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.socket = Some(path.into());
        self
    }

    /// Owns this process's main loop. Call on the main thread of a shell client.
    /// New monitors receive the same surfaces; unplugged monitors are cleaned up.
    pub fn run(self) -> Result<()> {
        if self.surfaces.is_empty() {
            bail!("a shell needs at least one surface");
        }
        let mut definitions = Vec::new();
        for surface in self.surfaces {
            if let SurfaceRole::Taskbar { size, .. } = surface.role
                && size <= 0
            {
                bail!("taskbar size must be positive");
            }
            let assets = Assets::new(&surface.entry)?;
            definitions.push((surface, assets));
        }
        let socket = self.socket.map(Ok).unwrap_or_else(socket_path)?;
        // Select Wayland before GTK initializes: an X11 window cannot be a layer surface.
        gdk::set_allowed_backends("wayland");
        gtk::init().context("cannot initialize GTK's Wayland display")?;
        if !gtk_layer_shell::is_supported() {
            bail!("the compositor does not support layer-shell; run this shell inside Waycore");
        }
        let display = gdk::Display::default().context("no Wayland display")?;
        let runtime = Rc::new(RefCell::new(Runtime {
            definitions,
            windows: Vec::new(),
            next_id: 0,
            bridge: Bridge::start(socket),
        }));
        for index in 0..display.n_monitors() {
            if let Some(monitor) = display.monitor(index) {
                runtime.borrow_mut().add_monitor(&monitor)?;
            }
        }
        let added = runtime.clone();
        let added_handler = display.connect_monitor_added(move |_, monitor| {
            if let Err(error) = added.borrow_mut().add_monitor(monitor) {
                tracing::error!(%error, "cannot create webview surfaces for monitor");
            }
        });
        let removed = runtime.clone();
        let removed_handler = display.connect_monitor_removed(move |_, monitor| {
            removed
                .borrow_mut()
                .windows
                .retain(|surface| &surface.monitor != monitor);
        });
        let timer_runtime = runtime.clone();
        let timer = glib::timeout_add_local(Duration::from_millis(16), move || {
            let runtime = timer_runtime.borrow();
            for delivery in runtime.bridge.receiver.try_iter().take(128) {
                let script = format!("window.__waycoreReceive?.({});", delivery.payload);
                for surface in &runtime.windows {
                    if delivery.target.is_none_or(|id| id == surface.id)
                        && let Err(error) = surface.webview.evaluate_script(&script)
                    {
                        tracing::debug!(%error, "cannot deliver webview IPC message");
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        gtk::main();
        timer.remove();
        display.disconnect(added_handler);
        display.disconnect(removed_handler);
        Ok(())
    }
}

struct Runtime {
    definitions: Vec<(Surface, Assets)>,
    windows: Vec<SurfaceWindow>,
    next_id: u64,
    bridge: Bridge,
}

impl Runtime {
    fn add_monitor(&mut self, monitor: &gdk::Monitor) -> Result<()> {
        if self.windows.iter().any(|surface| &surface.monitor == monitor) {
            return Ok(());
        }
        let mut created = Vec::new();
        for (definition, assets) in &self.definitions {
            self.next_id += 1;
            created.push(SurfaceWindow::new(
                self.next_id,
                monitor,
                definition,
                assets.clone(),
                self.bridge.sender.clone(),
            )?);
        }
        self.windows.extend(created);
        Ok(())
    }
}

struct SurfaceWindow {
    id: u64,
    monitor: gdk::Monitor,
    webview: WebView,
    window: gtk::Window,
}

impl SurfaceWindow {
    fn new(
        id: u64,
        monitor: &gdk::Monitor,
        surface: &Surface,
        assets: Assets,
        sender: Sender,
    ) -> Result<Self> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title(&surface.namespace);
        window.init_layer_shell();
        window.set_namespace(&surface.namespace);
        window.set_monitor(monitor);
        match surface.role {
            SurfaceRole::Desktop => {
                window.set_layer(Layer::Background);
                window.set_keyboard_mode(KeyboardMode::None);
                for edge in [
                    gtk_layer_shell::Edge::Top,
                    gtk_layer_shell::Edge::Bottom,
                    gtk_layer_shell::Edge::Left,
                    gtk_layer_shell::Edge::Right,
                ] {
                    window.set_anchor(edge, true);
                }
                // Ignore other exclusive zones so wallpaper covers the whole output.
                window.set_exclusive_zone(-1);
                window.set_default_size(1, 1);
            }
            SurfaceRole::Taskbar { edge, size } => {
                window.set_layer(Layer::Top);
                window.set_keyboard_mode(KeyboardMode::OnDemand);
                let (anchor, perpendicular, width, height) = match edge {
                    Edge::Top => (
                        gtk_layer_shell::Edge::Top,
                        [gtk_layer_shell::Edge::Left, gtk_layer_shell::Edge::Right],
                        1,
                        size,
                    ),
                    Edge::Bottom => (
                        gtk_layer_shell::Edge::Bottom,
                        [gtk_layer_shell::Edge::Left, gtk_layer_shell::Edge::Right],
                        1,
                        size,
                    ),
                    Edge::Left => (
                        gtk_layer_shell::Edge::Left,
                        [gtk_layer_shell::Edge::Top, gtk_layer_shell::Edge::Bottom],
                        size,
                        1,
                    ),
                    Edge::Right => (
                        gtk_layer_shell::Edge::Right,
                        [gtk_layer_shell::Edge::Top, gtk_layer_shell::Edge::Bottom],
                        size,
                        1,
                    ),
                };
                window.set_anchor(anchor, true);
                for edge in perpendicular {
                    window.set_anchor(edge, true);
                }
                window.set_default_size(width, height);
                window.set_size_request(width, height);
                window.set_exclusive_zone(size);
            }
        }
        if surface.transparent {
            window.set_app_paintable(true);
            if let Some(visual) = gtk::prelude::GtkWindowExt::screen(&window).and_then(|s| s.rgba_visual()) {
                window.set_visual(Some(&visual));
            }
        }
        let webview = WebViewBuilder::new()
            .with_url("waycore://shell/")
            .with_custom_protocol("waycore".into(), move |_, request| assets.response(request))
            .with_initialization_script_for_main_only(include_str!("bridge.js"), true)
            .with_navigation_handler(|uri| allowed_navigation(&uri))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_transparent(surface.transparent)
            .with_devtools(surface.devtools)
            .with_ipc_handler(move |request| {
                if !allowed_navigation(&request.uri().to_string()) {
                    return;
                }
                let parsed = Call::parse(request.body());
                match parsed {
                    Ok(call) => {
                        let request_id = call.id.clone();
                        if let Err(error) = sender.send(id, call) {
                            sender.reject(id, request_id, error.to_string());
                        }
                    }
                    Err(error) => tracing::warn!(%error, "invalid webview bridge request"),
                }
            })
            .build_gtk(&window)
            .context("cannot create shell webview")?;
        window.show_all();
        Ok(Self {
            id,
            monitor: monitor.clone(),
            webview,
            window,
        })
    }
}

impl Drop for SurfaceWindow {
    fn drop(&mut self) {
        self.window.close();
    }
}
