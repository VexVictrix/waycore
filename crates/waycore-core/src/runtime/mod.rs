//! Desktop startup, event-loop setup, logging and session environment.
pub mod builder;
pub mod desktop;
pub(crate) mod listener;
mod logging;
pub mod session;

pub use builder::{BackendKind, Builder};
pub use desktop::Desktop;
