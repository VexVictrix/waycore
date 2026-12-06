//! TOML parsing, layered defaults and configuration file loading.

use super::Config;
use std::path::{Path, PathBuf};

impl Config {
    /// Parses a config from TOML text and checks values serde can't
    /// (mode strings, ranges).
    pub fn from_toml(text: &str) -> Result<Self, String> {
        Self::from_toml_over(&toml::Table::new(), text)
    }

    /// Like [`Config::from_toml`], but with `text` laid over `defaults` (see
    /// the module docs, "Layered defaults").
    pub fn from_toml_over(defaults: &toml::Table, text: &str) -> Result<Self, String> {
        let user: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut merged = defaults.clone();
        merge(&mut merged, user);
        Self::from_table(merged)
    }

    /// The config when there is no file: just the desktop's defaults.
    pub fn from_defaults(defaults: &toml::Table) -> Result<Self, String> {
        Self::from_table(defaults.clone())
    }

    fn from_table(table: toml::Table) -> Result<Self, String> {
        let config: Self = table.try_into().map_err(|e: toml::de::Error| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    /// The default config file path for the desktop called `app` (a folder
    /// name such as `waycore`): `$XDG_CONFIG_HOME/<app>/config.toml`,
    /// falling back to `$HOME/.config/<app>/config.toml`.
    pub fn default_path(app: &str) -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
        Some(base.join(app).join("config.toml"))
    }

    /// The file to use: `explicit` (from `--config`), else [`Config::default_path`].
    pub fn resolve_path(explicit: Option<&Path>, app: &str) -> Option<PathBuf> {
        explicit
            .map(Path::to_path_buf)
            .or_else(|| Self::default_path(app))
    }

    /// Reads and parses the file, laid over `defaults`. A missing file gives
    /// the defaults; an unreadable or invalid one is an error (with the
    /// parser's message).
    pub fn try_load(path: &Path, defaults: &toml::Table) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml_over(defaults, &text)
                .map_err(|err| format!("invalid config file {}:\n{err}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config file; using defaults");
                Self::from_defaults(defaults)
            }
            Err(err) => Err(format!("can't read config file {}: {err}", path.display())),
        }
    }

    /// Loads the config file, or the defaults when there is none.
    ///
    /// Never fails: a broken config must not stop the session from starting.
    /// Errors are logged and the defaults are used instead.
    ///
    /// `defaults` are the desktop's own defaults; they are checked when the
    /// desktop is set up (see `Desktop::with_config_defaults` in
    /// waycore-core), so falling back to them can't fail. If it somehow
    /// does, the built-in defaults are used.
    pub fn load(path: Option<&Path>, defaults: &toml::Table) -> Self {
        let fallback = || {
            Self::from_defaults(defaults).unwrap_or_else(|err| {
                tracing::error!("invalid desktop defaults: {err}\nUsing Waycore's built-in defaults.");
                Self::default()
            })
        };
        let Some(path) = path else {
            tracing::warn!("no config path (neither XDG_CONFIG_HOME nor HOME is set); using defaults");
            return fallback();
        };
        match Self::try_load(path, defaults) {
            Ok(config) => {
                tracing::info!(path = %path.display(), "loaded config");
                config
            }
            Err(err) => {
                tracing::error!("{err}\nUsing the defaults.");
                fallback()
            }
        }
    }
}

/// Lays `over` onto `base`: tables merge key by key, anything else replaces.
fn merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}
