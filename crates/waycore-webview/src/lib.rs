//! HTML/CSS/JavaScript desktop surfaces, hosted in a separate Wayland client.
//!
//! A [`Shell`] creates one [`Surface`] per monitor. Desktop surfaces sit behind
//! windows; taskbars reserve space so maximized windows do not cover them.
//! The injected `window.waycore` API exposes compositor queries, commands and
//! events over the existing IPC socket. See `docs/WEBVIEW.md` in the repository.
//!
//! Run this on the main thread of a **separate process**, never on Waycore's
//! compositor event loop. GTK/WebKit own this process's main loop.

mod assets;
mod bridge;
mod shell;

pub use shell::{Edge, Shell, Surface, SurfaceRole};
