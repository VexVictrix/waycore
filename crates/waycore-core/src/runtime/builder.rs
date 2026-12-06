//! Waycore as a library: everything a desktop environment needs to ship
//! its own compositor binary on top of Waycore.
//!
//! A desktop (Waydesk, for example) writes a `main.rs` like this:
//!
//! ```no_run
//! use waycore_core::{Builder, Desktop};
//!
//! fn main() -> anyhow::Result<()> {
//!     let desktop = Desktop::new("waydesk", "Waydesk")
//!         // The user's ~/.config/waydesk/config.toml is laid over these.
//!         .with_config_defaults("[plugins]\nwm = \"floating\"\n")
//!         .map_err(anyhow::Error::msg)?;
//!     Builder::new(desktop)
//!         .parse_args()? // --config, --backend, --help
//!         .run()
//! }
//! ```
//!
//! [`Builder::run`] sets up the compositor: logging (to
//! `~/.local/state/<id>/<id>.log` on hardware), the panic safety net, the
//! event loop, the backend, plugins, config watching, the session
//! environment and Xwayland. The desktop's names go where apps and services
//! look for them; see [`Desktop`].

use std::{ffi::OsString, path::PathBuf};

use calloop::signals::{Signal, Signals};
// Smithay re-exports calloop and wayland-server. Using the re-exports instead
// of depending on those crates directly keeps their versions in sync with it.
use crate::smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use crate::{Waycore, backend};

use super::logging::{init_logging, install_panic_hook};
use crate::Desktop;
/// Which backend to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// A window inside the current desktop.
    Winit,
    /// Real hardware (a TTY or a login manager).
    Udev,
}

impl BackendKind {
    /// Nested when there's a desktop to nest in, else hardware.
    pub fn auto() -> Self {
        let set = |v: &str| std::env::var_os(v).is_some_and(|s| !s.is_empty());
        if set("WAYLAND_DISPLAY") || set("DISPLAY") {
            Self::Winit
        } else {
            Self::Udev
        }
    }
}

/// Sets up and runs a compositor for one [`Desktop`].
pub struct Builder {
    desktop: Desktop,
    config_path: Option<PathBuf>,
    backend: Option<BackendKind>,
}

impl Builder {
    /// A compositor for `desktop`, with plugins selected by its config.
    pub fn new(desktop: Desktop) -> Self {
        Self {
            desktop,
            config_path: None,
            backend: None,
        }
    }

    /// Uses this config file instead of `~/.config/<id>/config.toml`.
    pub fn config_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.config_path = Some(path.into());
        self
    }

    /// Picks the backend instead of choosing automatically (nested when
    /// `WAYLAND_DISPLAY` or `DISPLAY` is set, hardware otherwise).
    pub fn backend(mut self, kind: BackendKind) -> Self {
        self.backend = Some(kind);
        self
    }

    /// Reads the standard flags from the process's command line. See
    /// [`Builder::args`].
    pub fn parse_args(self) -> anyhow::Result<Self> {
        self.args(std::env::args_os().skip(1))
    }

    /// Reads the standard flags: `--config <path>`, `--backend winit|udev`,
    /// and `-h`/`--help` (prints usage and exits). A desktop with its own
    /// flags can skip this and call [`Builder::config_path`] and
    /// [`Builder::backend`] instead.
    pub fn args(mut self, args: impl IntoIterator<Item = OsString>) -> anyhow::Result<Self> {
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.to_str() {
                Some("--config") => {
                    let path = iter
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("--config needs a path"))?;
                    self.config_path = Some(path.into());
                }
                Some("--backend") => {
                    let value = iter.next();
                    self.backend = Some(match value.as_ref().and_then(|v| v.to_str()) {
                        Some("winit") => BackendKind::Winit,
                        Some("udev") => BackendKind::Udev,
                        _ => anyhow::bail!("--backend needs winit or udev"),
                    });
                }
                Some("-h" | "--help") => {
                    eprintln!("{}", self.usage());
                    std::process::exit(0);
                }
                _ => anyhow::bail!("unknown argument {arg:?} (try --help)"),
            }
        }
        Ok(self)
    }

    fn usage(&self) -> String {
        let id = self.desktop.id();
        let name = self.desktop.name();
        format!(
            "\
usage: {id} [--config <path>] [--backend winit|udev]

  --config <path>    use this config file instead of ~/.config/{id}/config.toml
  --backend winit    run as a window inside your current desktop
  --backend udev     run on real hardware (from a TTY or a login manager)

Without --backend, {name} runs nested when WAYLAND_DISPLAY or DISPLAY is
set, and on hardware otherwise."
        )
    }

    /// Runs the compositor until it quits (a quit command, or SIGTERM,
    /// SIGINT or SIGHUP).
    ///
    /// Call this from `main` before starting any threads: it blocks those
    /// signals so they arrive through the event loop, and threads started
    /// earlier wouldn't inherit that (the signal would kill the process
    /// instead of quitting cleanly). It also installs the global `tracing`
    /// subscriber and a panic hook, so call it once.
    pub fn run(self) -> anyhow::Result<()> {
        // A logout (SIGTERM), Ctrl+C in the terminal (SIGINT) or a hang-up
        // (SIGHUP) quits cleanly, so the session environment gets cleaned up.
        // This must come before any thread starts (winit, zbus, the config
        // watcher); see above.
        let signals = Signals::new(&[Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP])?;
        let Self {
            desktop,
            config_path,
            backend,
        } = self;
        let kind = backend.unwrap_or_else(BackendKind::auto);
        // On hardware there's no terminal to read; log to a file too.
        let log_file = init_logging(kind == BackendKind::Udev, &desktop);
        install_panic_hook();
        tracing::info!(
            desktop = desktop.name(),
            waycore = env!("CARGO_PKG_VERSION"),
            backend = ?kind,
            "starting"
        );
        if let Some(path) = &log_file {
            tracing::info!(path = %path.display(), "logging to file");
        }

        let config_path = config_path.or_else(|| desktop.default_config_path());
        let config = desktop.load_config(config_path.as_deref());
        crate::runtime::session::SessionEnv::check_dbus();

        // The event loop sleeps until something is ready (a client message,
        // an input event, a timer), runs that source's callback, then sleeps
        // again.
        let mut event_loop: EventLoop<'static, Waycore> = EventLoop::try_new()?;
        // The Wayland display tracks clients and the protocol objects they create.
        let display: Display<Waycore> = Display::new()?;

        let mut state = match kind {
            BackendKind::Winit => {
                let (data, winit_loop) = backend::winit::init()?;
                let mut state = Waycore::new(
                    &mut event_loop,
                    display,
                    backend::Backend::Winit(data),
                    desktop,
                    config,
                    config_path,
                )?;
                backend::winit::register(&mut event_loop, winit_loop)?;
                state.apply_output_layout();
                state
            }
            BackendKind::Udev => {
                let (data, sources) = backend::udev::init()?;
                let mut state = Waycore::new(
                    &mut event_loop,
                    display,
                    backend::Backend::Udev(data),
                    desktop,
                    config,
                    config_path,
                )?;
                // Lights up the connected monitors and applies the layout.
                backend::udev::register(&mut event_loop, sources, &mut state)?;
                state
            }
        };
        // After the outputs exist: plugins get them in their first snapshot.
        state.start_plugins();
        state.watch_config();

        event_loop
            .handle()
            .insert_source(signals, |event, _, state| {
                tracing::info!(signal = ?event.signal(), "signal received");
                state.quit();
            })
            .map_err(|e| anyhow::anyhow!("couldn't watch signals: {}", e.error))?;

        let socket = state.socket_name.to_string_lossy().into_owned();
        tracing::info!("listening on {socket}; try: WAYLAND_DISPLAY={socket} foot");

        // DESIGN.md section 8: export the environment *before* starting
        // anything, so D-Bus-activated apps (gnome-terminal-server) find our
        // socket.
        let nested = state.backend.is_nested();
        state.session_env.export(nested);
        // Autostart runs once Xwayland is ready (or failed, or is disabled),
        // so X11 programs in it find DISPLAY.
        state.start_xwayland();

        event_loop.run(None, &mut state, |state| state.on_loop_iteration())?;

        tracing::info!("exited cleanly");
        Ok(())
    }
}
