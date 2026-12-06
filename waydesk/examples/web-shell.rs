//! Standalone webview shell client; see docs/WEBVIEW.md.
#[path = "../src/webview.rs"]
mod webview;

fn main() -> anyhow::Result<()> {
    webview::run(std::env::args_os().skip(1))
}
