//! Configuration for Waycore.
//!
//! The config file is TOML at `$XDG_CONFIG_HOME/<desktop>/config.toml`
//! (usually `~/.config/waycore/config.toml`; a desktop built on Waycore uses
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

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::Deserialize;

/// The whole config file.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Programs Waycore starts for you.
    pub programs: Programs,
    /// Input device settings.
    pub input: Input,
    /// Copy and paste.
    pub clipboard: Clipboard,
    /// Which plugins fill which role.
    pub plugins: Plugins,
    /// X11 apps.
    pub xwayland: Xwayland,
    /// Each plugin's own settings, `[plugin.<name>]`. Waycore doesn't look
    /// inside; the plugin parses its table itself.
    pub plugin: BTreeMap<String, toml::Table>,
    /// Monitor settings by connector name, `[output."DP-1"]`. Run
    /// `waycorectl outputs` to see the names.
    pub output: BTreeMap<String, Output>,
}

/// One monitor's settings. Everything is optional.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Output {
    /// `"WIDTHxHEIGHT"` or `"WIDTHxHEIGHT@HZ"`, e.g. `"2560x1440@144"`.
    /// Default: the monitor's preferred mode.
    pub mode: Option<String>,
    /// Top-left corner in the global layout, logical pixels. Default: to the
    /// right of the previous monitor.
    pub position: Option<[i32; 2]>,
    /// 1.0, 1.5, 2.0, ... Default 1.0. Apps render sharply only at whole
    /// numbers until fractional scaling (post-MVP).
    pub scale: Option<f64>,
    /// `"normal"`, `"90"`, `"180"`, `"270"`, `"flipped"`, `"flipped-90"`,
    /// `"flipped-180"` or `"flipped-270"`. Rotation is counter-clockwise.
    pub transform: Option<String>,
}

/// A parsed `mode` string.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeSpec {
    pub width: i32,
    pub height: i32,
    /// Refresh rate in Hz, if given.
    pub refresh: Option<f64>,
}

impl ModeSpec {
    pub fn parse(s: &str) -> Option<Self> {
        let (size, refresh) = match s.split_once('@') {
            Some((size, hz)) => (size, Some(hz.trim().trim_end_matches("Hz").parse::<f64>().ok()?)),
            None => (s, None),
        };
        let (w, h) = size.trim().split_once('x')?;
        let (width, height) = (w.parse().ok()?, h.parse().ok()?);
        (width > 0 && height > 0).then_some(Self {
            width,
            height,
            refresh,
        })
    }
}

/// The transform names `Output::transform` accepts.
pub const TRANSFORMS: &[&str] = &[
    "normal",
    "90",
    "180",
    "270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

impl Output {
    fn validate(&self, name: &str) -> Result<(), String> {
        if let Some(mode) = &self.mode
            && ModeSpec::parse(mode).is_none()
        {
            return Err(format!(
                "output {name:?}: mode {mode:?} is not like \"1920x1080\" or \"1920x1080@60\""
            ));
        }
        if let Some(scale) = self.scale
            && !(0.25..=8.0).contains(&scale)
        {
            return Err(format!("output {name:?}: scale {scale} is outside 0.25 to 8"));
        }
        if let Some(t) = &self.transform
            && !TRANSFORMS.contains(&t.as_str())
        {
            return Err(format!(
                "output {name:?}: transform {t:?} is not one of {}",
                TRANSFORMS.join(", ")
            ));
        }
        Ok(())
    }
}

/// X11 app support.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Xwayland {
    /// Start Xwayland so X11 apps (xterm, Steam, older games) run. Takes
    /// effect at startup.
    pub enabled: bool,
}

impl Default for Xwayland {
    fn default() -> Self {
        Self { enabled: true }
    }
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

/// Programs Waycore starts for you.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Programs {
    /// Terminal started by Mod+Enter (Super on hardware, Alt when nested), as
    /// a program followed by its arguments. Not run through a shell.
    pub terminal: Vec<String>,
    /// Programs started once when Waycore starts, in order. Each entry is a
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
    /// offered to apps unless this is `true`. Applies live on reload.
    pub primary_selection: bool,
}

/// Input device settings.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub keyboard: Keyboard,
    /// Touchpads (on real hardware; ignored when nested).
    pub touchpad: Touchpad,
    /// Mice and other pointers that aren't touchpads.
    pub mouse: Mouse,
}

/// Touchpad settings, applied through libinput.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Touchpad {
    /// Tap with one finger to click (two: right click, three: middle).
    pub tap: bool,
    /// Content follows the fingers, like on a phone.
    pub natural_scroll: bool,
    /// Ignore the touchpad briefly while typing.
    pub disable_while_typing: bool,
    /// Pointer speed, from -1.0 (slow) to 1.0 (fast).
    pub accel_speed: f64,
}

impl Default for Touchpad {
    fn default() -> Self {
        Self {
            tap: true,
            natural_scroll: false,
            disable_while_typing: true,
            accel_speed: 0.0,
        }
    }
}

/// Mouse settings, applied through libinput.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mouse {
    pub natural_scroll: bool,
    /// Pointer speed, from -1.0 (slow) to 1.0 (fast).
    pub accel_speed: f64,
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

    fn validate(&self) -> Result<(), String> {
        for (name, output) in &self.output {
            output.validate(name)?;
        }
        for (what, speed) in [
            ("touchpad", self.input.touchpad.accel_speed),
            ("mouse", self.input.mouse.accel_speed),
        ] {
            if !(-1.0..=1.0).contains(&speed) {
                return Err(format!("input.{what}.accel_speed {speed} is outside -1.0 to 1.0"));
            }
        }
        Ok(())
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

/// Keeps a file watch alive; dropping it stops watching.
pub struct ConfigWatcher {
    _watcher: notify::RecommendedWatcher,
    /// The folder actually watched.
    watched: PathBuf,
}

impl ConfigWatcher {
    /// The folder being watched: the config file's own folder, or, while
    /// that doesn't exist yet, the nearest folder above it that does.
    pub fn watched_dir(&self) -> &Path {
        &self.watched
    }
}

/// What a [`watch`] noticed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    /// The config file was written, created or replaced: reload it.
    Changed,
    /// A folder on the way to the config file appeared, or the config
    /// folder went away: call [`watch`] again so it watches the right
    /// folder, then reload if the file now exists (it may have been created
    /// before the new watch started).
    Rearm,
}

/// Calls `on_event` (on a background thread) when the config file changes,
/// or when the watch needs to be set up again.
///
/// Watches the *folder*, not the file: editors often save by writing a new
/// file and renaming it over the old one, which a watch on the old file would
/// miss. Expect several `Changed` calls per save; debounce on the receiving
/// side.
///
/// **A folder that doesn't exist yet.** With no `~/.config/waydesk/` at
/// startup, this watches the nearest folder above it that exists (say
/// `~/.config/`), and reports [`WatchEvent::Rearm`] when the next folder on
/// the way down appears. The caller then calls `watch` again, which moves the
/// watch one or more levels closer. (The watch can't move itself: adding a
/// watch from inside notify's callback deadlocks on Linux.)
pub fn watch(path: &Path, on_event: impl Fn(WatchEvent) + Send + 'static) -> notify::Result<ConfigWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher as _};

    // `Path::new("config.toml").parent()` is `Some("")`, meaning "here".
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let watched = dir
        .ancestors()
        .find(|a| !a.as_os_str().is_empty() && a.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let direct = watched == dir;
    // While watching an ancestor: the name of the next folder down.
    let next = (!direct)
        .then(|| {
            dir.strip_prefix(&watched)
                .ok()?
                .components()
                .next()
                .map(|c| c.as_os_str().to_os_string())
        })
        .flatten();
    let name = path.file_name().map(|n| n.to_os_string());
    let dir_for_events = dir.clone();

    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        let named = |n: &Option<std::ffi::OsString>| {
            event
                .paths
                .iter()
                .any(|p| p.file_name().map(|f| f.to_os_string()) == *n)
        };
        let appeared = matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_));
        if direct {
            if appeared && named(&name) {
                on_event(WatchEvent::Changed);
            } else if matches!(event.kind, EventKind::Remove(_)) && event.paths.contains(&dir_for_events) {
                // The config folder itself was deleted; its watch is gone.
                on_event(WatchEvent::Rearm);
            }
        } else if appeared && named(&next) {
            on_event(WatchEvent::Rearm);
        }
    })?;
    watcher.watch(&watched, RecursiveMode::NonRecursive)?;
    Ok(ConfigWatcher {
        _watcher: watcher,
        watched,
    })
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
        let dir = std::env::temp_dir().join(format!("waycore-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            Config::try_load(&dir.join("absent.toml"), &toml::Table::new()).unwrap(),
            Config::default()
        );
        let broken = dir.join("broken.toml");
        std::fs::write(&broken, "[programs\n").unwrap();
        assert!(Config::try_load(&broken, &toml::Table::new()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn outputs_and_input_devices_parse() {
        let config = Config::from_toml(
            r#"
            [input.touchpad]
            natural_scroll = true

            [output."DP-1"]
            mode = "2560x1440@143.9"
            position = [0, 0]
            scale = 1.5
            transform = "90"
            "#,
        )
        .unwrap();
        assert!(config.input.touchpad.tap, "defaults kept");
        assert!(config.input.touchpad.natural_scroll);
        let dp = &config.output["DP-1"];
        assert_eq!(
            ModeSpec::parse(dp.mode.as_deref().unwrap()),
            Some(ModeSpec {
                width: 2560,
                height: 1440,
                refresh: Some(143.9)
            })
        );
        assert_eq!(dp.position, Some([0, 0]));
    }

    #[test]
    fn bad_output_values_are_rejected() {
        assert!(Config::from_toml("[output.X]\nmode = \"big\"").is_err());
        assert!(Config::from_toml("[output.X]\nscale = 0").is_err());
        assert!(Config::from_toml("[output.X]\ntransform = \"sideways\"").is_err());
        assert!(Config::from_toml("[input.mouse]\naccel_speed = 3.0").is_err());
        assert_eq!(ModeSpec::parse("1920x1080").map(|m| m.refresh), Some(None));
    }

    #[test]
    fn xwayland_is_on_by_default_and_can_be_turned_off() {
        assert!(Config::default().xwayland.enabled);
        assert!(
            !Config::from_toml("[xwayland]\nenabled = false")
                .unwrap()
                .xwayland
                .enabled
        );
    }

    #[test]
    fn user_file_is_laid_over_desktop_defaults() {
        let defaults: toml::Table = toml::from_str(
            r#"
            [plugins]
            wm = "desk-wm"
            input_filters = ["desk-keys"]
            [programs]
            terminal = ["desk-term"]
            [plugin.desk-wm]
            gap = 8
            border = 2
            "#,
        )
        .unwrap();
        // No file: the desktop's defaults, with Waycore's for everything else.
        let config = Config::from_defaults(&defaults).unwrap();
        assert_eq!(config.plugins.wm, "desk-wm");
        assert_eq!(config.input, Input::default());
        // A file: tables merge key by key, arrays and values replace.
        let config = Config::from_toml_over(
            &defaults,
            r#"
            [plugins]
            input_filters = []
            [plugin.desk-wm]
            gap = 0
            "#,
        )
        .unwrap();
        assert_eq!(config.plugins.wm, "desk-wm");
        assert!(config.plugins.input_filters.is_empty());
        assert_eq!(config.programs.terminal, ["desk-term"]);
        let wm = &config.plugin["desk-wm"];
        assert_eq!(wm["gap"].as_integer(), Some(0));
        assert_eq!(wm["border"].as_integer(), Some(2));
    }

    #[test]
    fn watch_follows_folders_created_after_it_started() {
        use std::{sync::mpsc, time::Duration};

        let root = std::env::temp_dir().join(format!("waycore-watch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a/b/config.toml");
        let (tx, rx) = mpsc::channel();
        let start = |tx: mpsc::Sender<WatchEvent>| {
            watch(&file, move |e| {
                let _ = tx.send(e);
            })
            .unwrap()
        };
        // Waits for `want`, skipping other events; panics after a while.
        let expect = |want: WatchEvent| loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(e) if e == want => break,
                Ok(_) => continue,
                Err(_) => panic!("no {want:?} event"),
            }
        };

        let w = start(tx.clone());
        assert_eq!(w.watched_dir(), root);
        std::fs::create_dir(root.join("a")).unwrap();
        expect(WatchEvent::Rearm);

        let w = start(tx.clone());
        assert_eq!(w.watched_dir(), root.join("a"));
        std::fs::create_dir(root.join("a/b")).unwrap();
        expect(WatchEvent::Rearm);

        let w = start(tx.clone());
        assert_eq!(w.watched_dir(), root.join("a/b"));
        std::fs::write(&file, "").unwrap();
        expect(WatchEvent::Changed);

        // Deleting the config folder asks for a new watch, one level up.
        std::fs::remove_dir_all(root.join("a/b")).unwrap();
        expect(WatchEvent::Rearm);
        drop(w);
        assert_eq!(start(tx).watched_dir(), root.join("a"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn typos_are_rejected() {
        assert!(Config::from_toml("[input.keyboard]\nxkb_layuot = \"de\"").is_err());
    }
}
