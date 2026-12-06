//! Configuration for Waycore.
//!
//! The config file is TOML at `$XDG_CONFIG_HOME/<desktop>/config.toml`
//! (the example uses `~/.config/waydesk/config.toml`; a desktop built on Waycore uses
//! its own folder name). Every field has a default, so the file and every
//! table in it are optional. `resources/default-config.toml` documents all
//! options.
//!
//! **Layered defaults.** A desktop built on Waycore can ship its own
//! defaults as TOML (say `[plugins] wm = "its-own-wm"`). The user's file is
//! laid over them: tables merge key by key, any other value (including an
//! array) replaces the default. See [`Config::from_toml_over`].
//!
//! Plugins are chosen in `[plugins]`, and each plugin reads its own table,
//! `[plugin.<name>]`. [`watch`] notices when the file changes, for live reload.

mod loading;
mod types;
mod validation;
mod watcher;

pub use types::*;
pub use watcher::{ConfigWatcher, WatchEvent, watch};

#[cfg(test)]
mod tests;
