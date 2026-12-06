//! The core side of the plugin system: building snapshots for plugins,
//! asking them for decisions, and (re)loading them from config.
//!
//! The core is *mechanism*: it can map a window anywhere, draw any frame and
//! run any command. The plugins are *policy*: where a window goes, what its
//! frame looks like, what a key does. This module is where the two meet.

mod decoration;
mod dispatch;
mod lifecycle;
mod policy;
mod snapshot;

pub use decoration::from_xdg;
pub use snapshot::{output_id, toplevel_ids};
