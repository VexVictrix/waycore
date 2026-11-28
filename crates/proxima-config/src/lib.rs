//! Configuration for Proxima.
//!
//! The config file is TOML at `$XDG_CONFIG_HOME/proxima/config.toml`
//! (usually `~/.config/proxima/config.toml`). Every field has a default, so
//! the file and every table in it are optional. `resources/default-config.toml`
//! documents all options.
//!
//! Plugins are chosen in `[plugins]`, and each plugin reads its own table,
//! `[plugin.<name>]`. [`watch`] notices when the file changes, for live reload.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::Deserialize;

/// The whole config file.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Programs Proxima starts for you.
    pub programs: Programs,
    /// Input device settings.
    pub input: Input,
    /// Copy and paste.
    pub clipboard: Clipboard,
    /// Which plugins fill which role.
    pub plugins: Plugins,
    /// Each plugin's own settings, `[plugin.<name>]`. Proxima doesn't look
    /// inside; the plugin parses its table itself.
    pub plugin: BTreeMap<String, toml::Table>,
}

/// Which plugins fill which role (DESIGN.md section 6).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Plugins {
    /// The window manager: `"floating"` or the toy `"cascade"`.
    pub wm: String,
    /// Server-side decorations: `"deco-basic"`, or `"none"` to let every app
    /// draw its own.
    pub decorator: String,
    /// Plugins that see keys and clicks first, highest priority first.
    pub input_filters: Vec<String>,
    /// Plugins that only watch events.
    pub observers: Vec<String>,
}

impl Default for Plugins {
    fn default() -> Self {
        Self {
            wm: "floating".into(),
            decorator: "deco-basic".into(),
            input_filters: vec!["keybinds".into()],
            observers: Vec::new(),
        }
    }
}

/// Programs Proxima starts for you.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Programs {
    /// Terminal started by Mod+Enter (Super on hardware, Alt when nested), as
    /// a program followed by its arguments. Not run through a shell.
    pub terminal: Vec<String>,
    /// Programs started once when Proxima starts, in order. Each entry is a
    /// program followed by its arguments (no shell), e.g. `[["gnome-terminal"]]`.
    pub autostart: Vec<Vec<String>>,
}

impl Default for Programs {
    fn default() -> Self {
        Self {
            terminal: vec!["gnome-terminal".into()],
            autostart: Vec::new(),
        }
    }
}

/// Copy and paste.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clipboard {
    /// Middle-click paste ("primary selection": selecting text copies it,
    /// middle-click pastes it). Off by default: the protocol isn't even
    /// offered to apps unless this is `true`. Takes effect at startup.
    pub primary_selection: bool,
}

/// Input device settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub keyboard: Keyboard,
}

/// Keyboard layout and key repeat.
///
/// The five `xkb_*` fields are handed to xkbcommon, the library that turns key
/// numbers into characters for a given layout. They mean the same as in
/// `setxkbmap` or sway's `xkb_layout`. Empty strings mean "system default"
/// (or the `XKB_DEFAULT_*` environment variables).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keyboard {
    /// Layouts, comma separated, e.g. `"us,de"`.
    pub xkb_layout: String,
    /// One variant per layout, comma separated, e.g. `"dvorak,"`.
    pub xkb_variant: String,
    /// Extra options, comma separated, e.g. `"caps:escape,compose:ralt"`.
    pub xkb_options: String,
    /// Keyboard model, e.g. `"pc105"`. Rarely needed.
    pub xkb_model: String,
    /// Rules file. Rarely needed.
    pub xkb_rules: String,
    /// Milliseconds a key must be held before it starts repeating.
    pub repeat_delay: i32,
    /// Repeats per second while a key is held.
    pub repeat_rate: i32,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            xkb_layout: String::new(),
            xkb_variant: String::new(),
            xkb_options: String::new(),
            xkb_model: String::new(),
            xkb_rules: String::new(),
            repeat_delay: 600,
            repeat_rate: 25,
        }
    }
}

impl Config {
    /// Parses a config from TOML text.
    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// The default config file path: `$XDG_CONFIG_HOME/proxima/config.toml`,
    /// falling back to `$HOME/.config/proxima/config.toml`.
    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
        Some(base.join("proxima").join("config.toml"))
    }

    /// The file to use: `explicit` (from `--config`), else [`Config::default_path`].
    pub fn resolve_path(explicit: Option<&Path>) -> Option<PathBuf> {
        explicit.map(Path::to_path_buf).or_else(Self::default_path)
    }

    /// Reads and parses the file. A missing file gives the defaults; an
    /// unreadable or invalid one is an error (with the parser's message).
    pub fn try_load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml(&text)
                .map_err(|err| format!("invalid config file {}:\n{err}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "no config file; using defaults");
                Ok(Self::default())
            }
            Err(err) => Err(format!("can't read config file {}: {err}", path.display())),
        }
    }

    /// Loads the config file, or the defaults when there is none.
    ///
    /// Never fails: a broken config must not stop the session from starting.
    /// Errors are logged and the defaults are used instead.
    pub fn load(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            tracing::warn!("no config path (neither XDG_CONFIG_HOME nor HOME is set); using defaults");
            return Self::default();
        };
        match Self::try_load(path) {
            Ok(config) => {
                tracing::info!(path = %path.display(), "loaded config");
                config
            }
            Err(err) => {
                tracing::error!("{err}\nUsing the defaults.");
                Self::default()
            }
        }
    }
}

/// Keeps a file watch alive; dropping it stops watching.
pub struct ConfigWatcher {
    _watcher: notify::RecommendedWatcher,
}

/// Calls `on_change` (on a background thread) whenever `path` is written,
/// created or replaced.
///
/// Watches the *directory*, not the file: editors often save by writing a new
/// file and renaming it over the old one, which a watch on the old file would
/// miss. Expect several calls per save; debounce on the receiving side.
pub fn watch(path: &Path, on_change: impl Fn() + Send + 'static) -> notify::Result<ConfigWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher as _};

    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let name = path.file_name().map(|n| n.to_os_string());
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        let relevant = matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_))
            && event
                .paths
                .iter()
                .any(|p| p.file_name().map(|n| n.to_os_string()) == name);
        if relevant {
            on_change();
        }
    })?;
    watcher.watch(&dir, RecursiveMode::NonRecursive)?;
    Ok(ConfigWatcher { _watcher: watcher })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
    }

    #[test]
    fn default_config_file_parses_and_matches_defaults() {
        let text = include_str!("../../../resources/default-config.toml");
        assert_eq!(Config::from_toml(text).unwrap(), Config::default());
    }

    #[test]
    fn partial_tables_keep_other_defaults() {
        let config = Config::from_toml(
            r#"
            [input.keyboard]
            xkb_layout = "us,de"
            "#,
        )
        .unwrap();
        assert_eq!(config.input.keyboard.xkb_layout, "us,de");
        assert_eq!(config.input.keyboard.repeat_rate, 25);
        assert_eq!(config.programs.terminal, vec!["gnome-terminal".to_string()]);
        assert!(!config.clipboard.primary_selection);
    }

    #[test]
    fn autostart_and_primary_selection_parse() {
        let config = Config::from_toml(
            r#"
            [programs]
            autostart = [["gnome-terminal"], ["mako", "--anchor", "top-right"]]

            [clipboard]
            primary_selection = true
            "#,
        )
        .unwrap();
        assert_eq!(config.programs.autostart.len(), 2);
        assert_eq!(config.programs.autostart[1][0], "mako");
        assert!(config.clipboard.primary_selection);
    }

    #[test]
    fn plugins_and_plugin_tables() {
        let config = Config::from_toml(
            r#"
            [plugins]
            wm = "cascade"
            decorator = "none"

            [plugin.keybinds.bind]
            "Mod+D" = { spawn = ["fuzzel"] }
            "#,
        )
        .unwrap();
        assert_eq!(config.plugins.wm, "cascade");
        assert_eq!(config.plugins.input_filters, vec!["keybinds".to_string()]);
        assert!(config.plugin["keybinds"].contains_key("bind"));
    }

    #[test]
    fn missing_file_is_defaults_but_broken_file_is_an_error() {
        let dir = std::env::temp_dir().join(format!("proxima-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            Config::try_load(&dir.join("absent.toml")).unwrap(),
            Config::default()
        );
        let broken = dir.join("broken.toml");
        std::fs::write(&broken, "[programs\n").unwrap();
        assert!(Config::try_load(&broken).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn typos_are_rejected() {
        assert!(Config::from_toml("[input.keyboard]\nxkb_layuot = \"de\"").is_err());
    }
}
