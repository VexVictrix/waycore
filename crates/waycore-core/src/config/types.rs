//! Configuration schema and built-in defaults.

use serde::Deserialize;
use std::collections::BTreeMap;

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
    /// Arguments to insert before a command running inside the terminal.
    pub terminal_exec_args: Vec<String>,
    /// Programs started once when Waycore starts, in order. Each entry is a
    /// program followed by its arguments (no shell), e.g. `[["gnome-terminal"]]`.
    pub autostart: Vec<Vec<String>>,
}

impl Default for Programs {
    fn default() -> Self {
        Self {
            terminal: vec!["gnome-terminal".into()],
            terminal_exec_args: vec!["--".into()],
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
