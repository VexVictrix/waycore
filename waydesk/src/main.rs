//! Example desktop built on Waycore, using the bundled plugin components.

use waycore_core::{Builder, Desktop};

#[cfg(feature = "webview")]
mod webview;

fn main() -> anyhow::Result<()> {
    #[cfg(feature = "webview")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--web-shell")) {
        return webview::run(std::env::args_os().skip(2));
    }

    Builder::new(Desktop::new("waydesk", "Waydesk"))
        .parse_args()?
        .run()
}
