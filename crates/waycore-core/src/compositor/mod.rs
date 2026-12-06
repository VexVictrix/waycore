//! Shared compositor state, window operations, commands and output layout.
pub mod commands;
mod init;
mod lifecycle;
pub mod outputs;
pub mod state;
pub mod windows;

pub use state::Waycore;
