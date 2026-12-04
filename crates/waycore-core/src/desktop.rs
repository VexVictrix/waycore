//! Which desktop is running on Waycore.
//!
//! Waycore is meant to be the base other desktop environments build on
//! (Waydesk is the first). Such a desktop ships its own compositor binary:
//! the Waycore core plus its own plugins, under its own name. A [`Desktop`]
//! holds what differs between them:
//!
//! - **`id`**, a lowercase folder-style name (`waycore`, `waydesk`). It names
//!   the config folder (`~/.config/<id>/config.toml`), the log folder
//!   (`~/.local/state/<id>/`), the optional systemd target
//!   (`<id>-session.target`) and `XDG_SESSION_DESKTOP`.
//! - **`name`**, the display name (`Waycore`, `Waydesk`). It becomes
//!   `XDG_CURRENT_DESKTOP`, which xdg-desktop-portal uses to pick its
//!   `<id>-portals.conf` and apps use to adapt (lowercased for the match).
//! - **Config defaults**, TOML the user's config file is laid over (for
//!   example which window manager plugin to use).
//!
//! What stays the same for every desktop: the IPC socket
//! (`$XDG_RUNTIME_DIR/waycore-<display>.sock`, also in `WAYCORE_SOCKET`),
//! because it's Waycore's API and `waycorectl` should work on all of them.

use std::path::PathBuf;

use waycore_config::Config;

/// The desktop environment running on Waycore. See the module docs.
#[derive(Debug, Clone, PartialEq)]
pub struct Desktop {
    id: String,
    name: String,
    config_defaults: toml::Table,
}

impl Desktop {
    /// A desktop called `name` (`"Waydesk"`), using `id` (`"waydesk"`) for
    /// folders and file names. Panics if `id` is empty or isn't lowercase
    /// ASCII letters, digits and `-`: it ends up in paths and unit names,
    /// and a bad one is a bug in the desktop's binary, not a runtime error.
    pub fn new(id: &str, name: &str) -> Self {
        assert!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "desktop id {id:?} must be lowercase letters, digits and '-'"
        );
        Self {
            id: id.into(),
            name: name.into(),
            config_defaults: toml::Table::new(),
        }
    }

    /// Plain Waycore, with its built-in defaults.
    pub fn waycore() -> Self {
        Self::new("waycore", "Waycore")
    }

    /// Adds defaults that the user's config file is laid over (tables merge
    /// key by key; other values replace). Checked here, so the desktop's
    /// own defaults can never be the reason a session fails to start.
    pub fn with_config_defaults(mut self, toml_text: &str) -> Result<Self, String> {
        let table: toml::Table = toml::from_str(toml_text).map_err(|e| e.to_string())?;
        Config::from_defaults(&table).map_err(|e| format!("invalid config defaults: {e}"))?;
        self.config_defaults = table;
        Ok(self)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn config_defaults(&self) -> &toml::Table {
        &self.config_defaults
    }

    /// `~/.config/<id>/config.toml` (respecting `XDG_CONFIG_HOME`).
    pub fn default_config_path(&self) -> Option<PathBuf> {
        Config::default_path(&self.id)
    }

    /// `~/.local/state/<id>` (respecting `XDG_STATE_HOME`): logs go here.
    pub fn state_dir(&self) -> Option<PathBuf> {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
        Some(base.join(&self.id))
    }

    /// The optional systemd user target started with the session.
    pub fn session_target(&self) -> String {
        format!("{}-session.target", self.id)
    }

    /// Loads the config: `path` (if any) laid over this desktop's defaults.
    /// Never fails; see [`Config::load`].
    pub fn load_config(&self, path: Option<&std::path::Path>) -> Config {
        Config::load(path, &self.config_defaults)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_derive_from_the_id() {
        let d = Desktop::new("waydesk", "Waydesk");
        assert_eq!(d.session_target(), "waydesk-session.target");
        assert!(
            d.default_config_path()
                .is_none_or(|p| p.ends_with("waydesk/config.toml"))
        );
    }

    #[test]
    #[should_panic]
    fn ids_with_spaces_are_refused() {
        Desktop::new("Way desk", "Waydesk");
    }

    #[test]
    fn bad_defaults_are_caught_early() {
        let d = Desktop::waycore();
        assert!(
            d.clone()
                .with_config_defaults("[plugins]\nwm = \"tiling\"")
                .is_ok()
        );
        assert!(
            d.clone()
                .with_config_defaults("[plugins]\nwmm = \"typo\"")
                .is_err()
        );
        assert!(d.with_config_defaults("not toml").is_err());
    }
}
