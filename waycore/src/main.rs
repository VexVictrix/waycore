//! The `waycore` binary: sets up logging, config, the event loop and a backend.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use calloop::signals::{Signal, Signals};
use waycore_config::Config;
// Smithay re-exports calloop and wayland-server. Using the re-exports instead
// of depending on those crates directly keeps their versions in sync with it.
use tracing_subscriber::{
    EnvFilter, Layer as _, fmt, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};
use waycore_core::smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use waycore_core::{Waycore, backend};
use waycore_plugin_host::Registry;

/// Every built-in plugin. The core never names a plugin; `config.toml`
/// picks from this list by name.
fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.add_wm::<waycore_wm_floating::Floating>();
    registry.add_wm::<waycore_wm_floating::Cascade>();
    registry.add_decorator::<waycore_deco_basic::DecoBasic>();
    registry.add_input_filter::<waycore_keybinds::Keybinds>();
    registry
}

/// Which backend to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    /// A window inside the current desktop.
    Winit,
    /// Real hardware (a TTY or a login manager).
    Udev,
}

impl BackendKind {
    /// Nested when there's a desktop to nest in, else hardware.
    fn auto() -> Self {
        let set = |v: &str| std::env::var_os(v).is_some_and(|s| !s.is_empty());
        if set("WAYLAND_DISPLAY") || set("DISPLAY") {
            Self::Winit
        } else {
            Self::Udev
        }
    }
}

fn main() -> anyhow::Result<()> {
    // A logout (SIGTERM), Ctrl+C in the terminal (SIGINT) or a hang-up
    // (SIGHUP) quits cleanly, so the session environment gets cleaned up.
    // This blocks those signals so they arrive through the event loop
    // instead. It must come before any thread starts (winit, zbus, the
    // config watcher): threads inherit the blocked set from this one, and
    // a thread that hadn't blocked them would get the default action, death.
    let signals = Signals::new(&[Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP])?;
    let args = parse_args()?;
    let kind = args.backend.unwrap_or_else(BackendKind::auto);
    // On hardware there's no terminal to read; log to a file too.
    let log_file = init_logging(kind == BackendKind::Udev);
    install_panic_hook();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), backend = ?kind, "starting Waycore");
    if let Some(path) = &log_file {
        tracing::info!(path = %path.display(), "logging to file");
    }

    let config_path = Config::resolve_path(args.config.as_deref());
    let config = Config::load(config_path.as_deref());
    waycore_core::session::SessionEnv::check_dbus();

    // The event loop sleeps until something is ready (a client message, an
    // input event, a timer), runs that source's callback, then sleeps again.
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
                config,
                config_path,
                registry(),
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
                config,
                config_path,
                registry(),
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

    // DESIGN.md section 8: export the environment *before* starting anything,
    // so D-Bus-activated apps (gnome-terminal-server) find our socket.
    let nested = state.backend.is_nested();
    state.session_env.export(nested);
    // Autostart runs once Xwayland is ready (or failed, or is disabled), so
    // X11 programs in it find DISPLAY.
    state.start_xwayland();

    event_loop.run(None, &mut state, |state| state.on_loop_iteration())?;

    tracing::info!("Waycore exited cleanly");
    Ok(())
}

/// Command-line flags.
#[derive(Default)]
struct Args {
    /// `--config <path>`: use this config file instead of the default one.
    config: Option<PathBuf>,
    /// `--backend winit|udev`: override the automatic choice.
    backend: Option<BackendKind>,
}

const USAGE: &str = "\
usage: waycore [--config <path>] [--backend winit|udev]

  --config <path>    use this config file instead of ~/.config/waycore/config.toml
  --backend winit    run as a window inside your current desktop
  --backend udev     run on real hardware (from a TTY or a login manager)

Without --backend, Waycore runs nested when WAYLAND_DISPLAY or DISPLAY is
set, and on hardware otherwise.";

fn parse_args() -> anyhow::Result<Args> {
    let mut args = Args::default();
    let mut iter = std::env::args_os().skip(1);
    while let Some(arg) = iter.next() {
        match arg.to_str() {
            Some("--config") => {
                let path = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--config needs a path"))?;
                args.config = Some(path.into());
            }
            Some("--backend") => {
                let value = iter.next();
                args.backend = Some(match value.as_ref().and_then(|v| v.to_str()) {
                    Some("winit") => BackendKind::Winit,
                    Some("udev") => BackendKind::Udev,
                    _ => anyhow::bail!("--backend needs winit or udev"),
                });
            }
            Some("-h" | "--help") => {
                eprintln!("{USAGE}");
                std::process::exit(0);
            }
            _ => anyhow::bail!("unknown argument {arg:?} (try --help)"),
        }
    }
    Ok(args)
}

/// `$XDG_STATE_HOME/waycore`, usually `~/.local/state/waycore`.
fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("waycore"))
}

/// Logs to stderr, and with `to_file` also to `waycore.log` in the state
/// directory (the previous run's log is kept as `waycore.log.old`). Filter
/// with `RUST_LOG`, e.g. `RUST_LOG=waycore_core=debug`. Defaults to `info`.
fn init_logging(to_file: bool) -> Option<PathBuf> {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr = fmt::layer().with_writer(std::io::stderr).with_filter(filter());

    let file = to_file.then(state_dir).flatten().and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("waycore.log");
        let _ = std::fs::rename(&path, dir.join("waycore.log.old"));
        let file = std::fs::File::create(&path).ok()?;
        Some((path, file))
    });
    let (path, file_layer) = match file {
        Some((path, file)) => {
            let writer = Arc::new(Mutex::new(file));
            let layer = fmt::layer()
                .with_ansi(false)
                .with_writer(move || LockedFile(writer.clone()))
                .with_filter(filter());
            (Some(path), Some(layer))
        }
        None => (None, None),
    };
    tracing_subscriber::registry()
        .with(stderr)
        .with(file_layer)
        .init();
    path
}

/// A `Write` for the shared log file (tracing asks for a writer per event).
struct LockedFile(Arc<Mutex<std::fs::File>>);

impl std::io::Write for LockedFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?
            .write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0
            .lock()
            .map_err(|_| std::io::Error::other("poisoned"))?
            .flush()
    }
}

/// Crash safety net (DESIGN.md M4): every panic goes into the log with a
/// backtrace, so a crash on hardware (no terminal to read) leaves a trace in
/// `~/.local/state/waycore/waycore.log`.
///
/// Restoring the TTY needs no code: when Waycore exits, even by panicking,
/// the session manager (logind or seatd) gets the devices back and returns
/// the VT to text mode. Plugin panics are caught (the plugin is disabled)
/// but logged here too.
fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic: {info}\n{backtrace}");
        default(info);
    }));
}
