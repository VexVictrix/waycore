//! The Proxima compositor core.
//!
//! Owns all compositor state ([`Proxima`]), speaks the Wayland protocol
//! through Smithay, routes input and renders. It never decides policy (where a
//! window goes, what a key does); from M3 it asks the plugin host for that.
//!
//! Layout follows DESIGN.md section 11:
//! - [`backend`]: talks to the display and input hardware (winit for now).
//! - [`handlers`]: one module per Wayland protocol.
//! - [`input`]: turns backend input events into client events, grabs and commands.
//! - [`grabs`]: moving and resizing windows with the pointer.
//! - [`commands`]: applies [`Command`](proxima_plugin_api::Command)s; focus.
//! - [`render`]: render elements and frame callbacks.
//! - [`cursor`]: the xcursor theme image.
//! - [`session`]: environment for apps, exported to D-Bus and systemd.
//! - [`state`]: the [`Proxima`] struct and the Wayland socket.

pub mod backend;
pub mod commands;
pub mod cursor;
pub mod grabs;
pub mod handlers;
pub mod input;
pub mod render;
pub mod session;
pub mod state;

pub use state::{ClientState, Proxima};

/// Re-exported so the binary uses exactly the Smithay revision we pin.
pub use smithay;
