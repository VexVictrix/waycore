//! Public plugin API for Proxima.
//!
//! This crate is what plugins compile against: the `Plugin`, `WindowManager`,
//! `Decorator` and `InputFilter` traits, the `Event` and `Command` enums, and
//! snapshot types such as `WindowInfo`. See DESIGN.md sections 5 and 6.
//!
//! Rule: this crate must never depend on `smithay`. Plugins see `WindowId`s
//! and plain-data snapshots only, so Smithay upgrades never break them.
//!
//! M1 starts it with [`WindowId`] and a first [`Command`] set, because even the
//! hard-coded M1 keybindings go through `Command`. The traits arrive in M3.

use std::fmt;

/// A stable handle to one window.
///
/// Ids are never reused within a session, so a stale id simply stops
/// matching any window instead of pointing at the wrong one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "window#{}", self.0)
    }
}

/// Something the compositor should do.
///
/// Keybindings, IPC, D-Bus and plugins all go through this one enum, so a
/// feature added here is reachable from every entry point. Commands are queued
/// and applied by the core in order, once per event-loop iteration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Command {
    /// Start a program. `cmd[0]` is the program, the rest its arguments
    /// (no shell). `env` is added to Proxima's own environment.
    Spawn {
        cmd: Vec<String>,
        env: Vec<(String, String)>,
    },
    /// Stop the compositor.
    Quit,
    /// Politely ask a window to close (like clicking its close button).
    /// The app may ask to save first, or ignore it.
    Close(WindowId),
    /// Give a window keyboard focus and raise it to the top.
    Focus(WindowId),
}
