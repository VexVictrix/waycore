//! Logging and crash reporting for a desktop session.

use crate::Desktop;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tracing_subscriber::{
    EnvFilter, Layer as _, fmt, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

/// Logs to stderr, and with `to_file` also to `<id>.log` in the desktop's
/// state directory (the previous run's log is kept as `<id>.log.old`).
/// Filter with `RUST_LOG`, e.g. `RUST_LOG=waycore_core=debug`. Defaults to
/// `info`.
pub(super) fn init_logging(to_file: bool, desktop: &Desktop) -> Option<PathBuf> {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let stderr = fmt::layer().with_writer(std::io::stderr).with_filter(filter());

    let file = to_file.then(|| desktop.state_dir()).flatten().and_then(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("{}.log", desktop.id()));
        let _ = std::fs::rename(&path, dir.join(format!("{}.log.old", desktop.id())));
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
/// `~/.local/state/<id>/<id>.log`.
///
/// Restoring the TTY needs no code: when the compositor exits, even by panicking,
/// the session manager (logind or seatd) gets the devices back and returns
/// the VT to text mode. Plugin panics are caught (the plugin is disabled)
/// but logged here too.
pub(super) fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic: {info}\n{backtrace}");
        default(info);
    }));
}
