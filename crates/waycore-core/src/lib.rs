//! Waycore compositor mechanism, organized by subsystem.
//!
//! - [`runtime`]: desktop identity, startup, logging and session environment.
//! - [`config`]: schema, layered TOML loading, validation and file watching.
//! - [`compositor`]: shared state, lifecycle, windows, commands and output layout.
//! - [`input`]: input events, focus, hit testing and interactive grabs.
//! - [`rendering`]: renderer-independent frames, decoration pixels and cursors.
//! - [`protocols`]: Wayland handlers and XWayland integration.
//! - [`backend`]: nested winit and hardware udev implementations.
//! - [`integration`]: plugin snapshots, policy dispatch, IPC and config reload.
//!
//! Policy lives in `waycore-plugins`, using the Smithay-free `waycore-api`.

pub mod backend;
pub mod compositor;
pub mod config;
pub mod input;
pub mod integration;
pub mod protocols;
pub mod rendering;
pub mod runtime;

pub use compositor::Waycore;
pub use protocols::client::ClientState;
pub use runtime::{BackendKind, Builder, Desktop};

// Preserve existing module paths for desktops already using the library.
pub use compositor::{commands, outputs, state, windows};
pub use input::{focus, grabs};
pub use integration::{ipc, plugins};
pub use protocols::{handlers, xwayland};
pub use rendering::{cursor, decorations, frame as render};
pub use runtime::{builder, desktop, session};

/// The Smithay revision pinned by this workspace.
pub use smithay;
/// Public plugin traits, commands and snapshots; contains no Smithay types.
pub use waycore_api as plugin_api;
