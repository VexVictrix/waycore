//! The Waycore compositor core.
//!
//! Owns all compositor state ([`Waycore`]), speaks the Wayland protocol
//! through Smithay, routes input and renders. It never decides policy (where a
//! window goes, what a key does, what a title bar looks like); it asks the
//! plugins for that (see [`plugins`]).
//!
//! Layout follows DESIGN.md section 11:
//! - [`backend`]: talks to the display and input hardware (winit nested, udev on hardware).
//! - [`handlers`]: one module per Wayland protocol.
//! - [`input`]: turns backend input events into client events, grabs and commands.
//! - [`grabs`]: moving and resizing windows with the pointer.
//! - [`desktop`]: which desktop runs on Waycore (names, folders, config defaults).
//! - [`commands`]: applies [`Command`](waycore_plugin_api::Command)s; focus.
//! - [`plugins`]: snapshots for plugins, asking them, (re)loading them.
//! - [`decorations`]: server-side frames from the decorator plugin.
//! - [`ipc`]: the IPC socket for `waycorectl` and scripts.
//! - [`outputs`]: monitor layout, scale and rotation from config.
//! - [`render`]: render elements and frame callbacks.
//! - [`cursor`]: the xcursor theme image.
//! - [`session`]: environment for apps, exported to D-Bus and systemd.
//! - [`state`]: the [`Waycore`] struct and the Wayland socket.
//! - [`windows`]: operations that work on Wayland and X11 windows alike.
//! - [`focus`]: what can have keyboard focus (a surface or an X11 window).
//! - [`xwayland`]: running Xwayland and managing X11 windows.

pub mod backend;
pub mod commands;
pub mod cursor;
pub mod decorations;
pub mod desktop;
pub mod focus;
pub mod grabs;
pub mod handlers;
pub mod input;
pub mod ipc;
pub mod outputs;
pub mod plugins;
pub mod render;
pub mod session;
pub mod state;
pub mod windows;
pub mod xwayland;

pub use desktop::Desktop;
pub use state::{ClientState, Waycore};

/// Re-exported so the binary uses exactly the Smithay revision we pin.
pub use smithay;
