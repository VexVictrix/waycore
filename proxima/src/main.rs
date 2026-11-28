//! The `proxima` binary: sets up logging, config, the event loop and a backend.

// Smithay re-exports calloop and wayland-server. Using the re-exports instead
// of depending on those crates directly keeps their versions in sync with it.
use proxima_config::Config;
use proxima_core::smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use proxima_core::{Proxima, backend};
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    init_logging();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting Proxima");

    let config = Config::load(None);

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
    )?;
    backend::winit::register(&mut event_loop, winit_loop)?;

    let socket = state.socket_name.to_string_lossy();
    tracing::info!("listening on {socket}; try: WAYLAND_DISPLAY={socket} foot");

    event_loop.run(None, &mut state, |state| state.on_loop_iteration())?;

    tracing::info!("Proxima exited cleanly");
    Ok(())
}

/// Logs to stderr. Filter with `RUST_LOG`, e.g. `RUST_LOG=proxima_core=debug`
/// or `RUST_LOG=trace`. Defaults to `info`.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}
