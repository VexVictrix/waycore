//! Run inside a Waycore session; see docs/WEBVIEW.md.
use std::path::PathBuf;
use waycore_webview::{Edge, Shell, Surface};

pub fn run(args: impl Iterator<Item = std::ffi::OsString>) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("webview");
    let mut devtools = false;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--assets") => {
                directory = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--assets needs a frontend directory"))?
                    .into()
            }
            Some("--devtools") => devtools = true,
            Some("--help" | "-h") => {
                eprintln!(
                    "usage: web-shell [--assets <directory>] [--devtools]\n\nLoads desktop.html and taskbar.html on every monitor inside Waycore."
                );
                return Ok(());
            }
            _ => anyhow::bail!("unknown argument {arg:?}; see --help"),
        }
    }
    Shell::new()
        .with_surface(
            Surface::desktop(directory.join("desktop.html"))
                .namespace("waydesk-web-desktop")
                .devtools(devtools),
        )
        .with_surface(
            Surface::taskbar(directory.join("taskbar.html"), Edge::Bottom, 48)
                .namespace("waydesk-web-taskbar")
                .devtools(devtools),
        )
        .run()
}
