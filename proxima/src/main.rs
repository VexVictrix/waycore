//! The `proxima` binary: sets up logging, config, the event loop and a backend.

// Smithay re-exports calloop and wayland-server. Using the re-exports instead
// of depending on those crates directly keeps their versions in sync with it.
use proxima_config::Config;
use proxima_core::smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use proxima_core::{Proxima, backend};
use proxima_plugin_host::Registry;
use tracing_subscriber::EnvFilter;

/// Every built-in plugin. The core never names a plugin; `config.toml`
/// picks from this list by name.
fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.add_wm::<proxima_wm_floating::Floating>();
    registry.add_wm::<proxima_wm_floating::Cascade>();
    registry.add_decorator::<proxima_deco_basic::DecoBasic>();
    registry.add_input_filter::<proxima_keybinds::Keybinds>();
    registry
}

fn main() -> anyhow::Result<()> {
    init_logging();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting Proxima");

    let config_path = Config::resolve_path(parse_args()?.config.as_deref());
    let config = Config::load(config_path.as_deref());
    proxima_core::session::SessionEnv::check_dbus();

    // The event loop sleeps until something is ready (a client message, an
    // input event, a timer), runs that source's callback, then sleeps again.
    let mut event_loop: EventLoop<'static, Proxima> = EventLoop::try_new()?;
    // The Wayland display tracks clients and the protocol objects they create.
    let display: Display<Proxima> = Display::new()?;

    let (winit_data, winit_loop) = backend::winit::init()?;
    let mut state = Proxima::new(
        &mut event_loop,
        display,
        backend::Backend::Winit(winit_data),
        config,
        config_path,
        registry(),
    )?;
    backend::winit::register(&mut event_loop, winit_loop)?;
    // After the outputs exist: plugins get them in their first snapshot.
    state.start_plugins();
    state.watch_config();

    let socket = state.socket_name.to_string_lossy().into_owned();
    tracing::info!("listening on {socket}; try: WAYLAND_DISPLAY={socket} foot");

    // DESIGN.md section 8: export the environment *before* starting anything,
    // so D-Bus-activated apps (gnome-terminal-server) find our socket.
    let nested = state.backend.is_nested();
    state.session_env.export(nested);
    state.run_autostart();

    event_loop.run(None, &mut state, |state| state.on_loop_iteration())?;

    tracing::info!("Proxima exited cleanly");
    Ok(())
}

/// Command-line flags.
#[derive(Default)]
struct Args {
    /// `--config <path>`: use this config file instead of the default one.
    config: Option<std::path::PathBuf>,
}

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
            Some("-h" | "--help") => {
                eprintln!("usage: proxima [--config <path>]");
                std::process::exit(0);
            }
            _ => anyhow::bail!("unknown argument {arg:?} (try --help)"),
        }
    }
    Ok(args)
}

/// Logs to stderr. Filter with `RUST_LOG`, e.g. `RUST_LOG=proxima_core=debug`
/// or `RUST_LOG=trace`. Defaults to `info`.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}
