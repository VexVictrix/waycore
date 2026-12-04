//! Keybindings: maps key combos from config to [`Command`]s, and Mod+drag to
//! interactive move and resize.
//!
//! Config (`[plugin.keybinds]`), merged over the defaults:
//!
//! ```toml
//! [plugin.keybinds.bind]
//! "Mod+Return" = "terminal"
//! "Mod+D" = { spawn = ["fuzzel"] }
//! "Mod+Q" = "none"            # remove a default binding
//! ```
//!
//! *Mod* is Super on real hardware and Alt when nested, because host desktops
//! keep Super for themselves.
//!
//! Built-in plugins use only the public `waycore-plugin-api`, never Smithay.

use std::collections::BTreeMap;

use serde::Deserialize;
use waycore_plugin_api::{
    API_VERSION, Command, Context, Edges, Flow, InputFilter, KeyEvent, Modifiers, Plugin, PluginError,
    PluginInfo, PointerEvent, WindowStateChange,
};

/// What a binding does, as written in config.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Action {
    /// `"terminal"`, `"close"`, `"kill"`, `"quit"`, `"maximize"`,
    /// `"reload-config"`, or `"none"` to remove a binding.
    Named(String),
    /// `{ spawn = ["program", "arg"] }`
    Spawn { spawn: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Combo → action. Merged over [`default_bindings`].
    pub bind: BTreeMap<String, Action>,
    /// Mod+left-drag moves a window, Mod+right-drag resizes it.
    pub mouse: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: BTreeMap::new(),
            mouse: true,
        }
    }
}

/// The built-in bindings (the same as M1's hard-coded ones, plus a few).
pub fn default_bindings() -> Vec<(&'static str, Action)> {
    let named = |s: &str| Action::Named(s.into());
    vec![
        ("Mod+Return", named("terminal")),
        ("Mod+Q", named("close")),
        ("Mod+Shift+E", named("quit")),
        ("Mod+M", named("maximize")),
        ("Mod+Shift+R", named("reload-config")),
    ]
}

/// Which physical key acts as Mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKey {
    Super,
    Alt,
}

/// A parsed combo such as `Mod+Shift+E`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo {
    pub mods: Modifiers,
    /// Lower-cased xkb key name.
    pub key: String,
}

impl Combo {
    pub fn parse(text: &str, mod_key: ModKey) -> Result<Self, String> {
        let mut mods = Modifiers::default();
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let (key, modifiers) = parts.split_last().ok_or("empty combo")?;
        if key.is_empty() {
            return Err(format!("{text:?}: no key after the last '+'"));
        }
        for m in modifiers {
            match m.to_ascii_lowercase().as_str() {
                "mod" => match mod_key {
                    ModKey::Super => mods.logo = true,
                    ModKey::Alt => mods.alt = true,
                },
                "super" | "logo" | "win" => mods.logo = true,
                "alt" => mods.alt = true,
                "ctrl" | "control" => mods.ctrl = true,
                "shift" => mods.shift = true,
                other => return Err(format!("{text:?}: unknown modifier {other:?}")),
            }
        }
        let key = match key.to_ascii_lowercase().as_str() {
            "enter" => "return".to_string(),
            "esc" => "escape".to_string(),
            other => other.to_string(),
        };
        Ok(Self { mods, key })
    }

    pub fn matches(&self, event: &KeyEvent) -> bool {
        self.mods == event.mods && self.key.eq_ignore_ascii_case(&event.name)
    }
}

fn command_for(action: &Action, cx: &Context) -> Option<Command> {
    match action {
        Action::Spawn { spawn } => Some(Command::Spawn {
            cmd: spawn.clone(),
            env: Vec::new(),
        }),
        Action::Named(name) => match name.as_str() {
            "terminal" => Some(Command::SpawnTerminal),
            "quit" => Some(Command::Quit),
            "reload-config" => Some(Command::ReloadConfig),
            "close" => cx.focused().map(Command::Close),
            "kill" => cx.focused().map(Command::Kill),
            "maximize" => cx
                .focused()
                .map(|id| Command::SetState(id, WindowStateChange::ToggleMaximize)),
            _ => None,
        },
    }
}

fn is_known(action: &Action) -> bool {
    match action {
        Action::Spawn { spawn } => !spawn.is_empty(),
        Action::Named(n) => matches!(
            n.as_str(),
            "terminal" | "quit" | "reload-config" | "close" | "kill" | "maximize" | "none"
        ),
    }
}

/// The keybindings plugin.
#[derive(Default)]
pub struct Keybinds {
    bindings: Vec<(Combo, Action)>,
    mouse: bool,
    mod_key: Option<ModKey>,
}

impl Keybinds {
    /// Builds the binding table from config. Bad entries are logged and skipped.
    pub fn configure(&mut self, config: Config, mod_key: ModKey) {
        let mut merged: Vec<(String, Action)> = default_bindings()
            .into_iter()
            .map(|(k, a)| (k.to_string(), a))
            .collect();
        merged.extend(config.bind);

        let mut bindings: Vec<(Combo, Action)> = Vec::new();
        for (text, action) in merged {
            if !is_known(&action) {
                tracing::warn!(combo = text, ?action, "keybinds: unknown action; skipped");
                continue;
            }
            match Combo::parse(&text, mod_key) {
                Ok(combo) => {
                    // A later entry (the user's) replaces an earlier one (a default).
                    bindings.retain(|(c, _)| *c != combo);
                    if action != Action::Named("none".into()) {
                        bindings.push((combo, action));
                    }
                }
                Err(err) => tracing::warn!("keybinds: {err}; skipped"),
            }
        }
        self.bindings = bindings;
        self.mouse = config.mouse;
        self.mod_key = Some(mod_key);
    }

    fn mod_held(&self, mods: &Modifiers) -> bool {
        match self.mod_key {
            Some(ModKey::Super) => mods.logo,
            Some(ModKey::Alt) => mods.alt,
            None => false,
        }
    }
}

impl Plugin for Keybinds {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: "keybinds",
            version: env!("CARGO_PKG_VERSION"),
            api_version: API_VERSION,
        }
    }

    fn init(&mut self, cx: &mut Context) -> Result<(), PluginError> {
        let config = cx.config::<Config>().map_err(|e| PluginError(e.to_string()))?;
        let mod_key = if cx.settings().nested {
            ModKey::Alt
        } else {
            ModKey::Super
        };
        self.configure(config, mod_key);
        tracing::info!(count = self.bindings.len(), ?mod_key, "keybindings ready");
        Ok(())
    }
}

impl InputFilter for Keybinds {
    fn on_key(&mut self, cx: &mut Context, key: &KeyEvent) -> Flow {
        if !key.pressed {
            return Flow::Pass;
        }
        let Some((_, action)) = self.bindings.iter().find(|(c, _)| c.matches(key)) else {
            return Flow::Pass;
        };
        // A bound combo is always swallowed, even when it does nothing right
        // now (Mod+Q with no window focused), so apps never see it.
        if let Some(command) = command_for(action, cx) {
            cx.run(command);
        }
        Flow::Consume
    }

    fn on_pointer(&mut self, cx: &mut Context, event: &PointerEvent) -> Flow {
        if !self.mouse || !event.pressed || !self.mod_held(&event.mods) {
            return Flow::Pass;
        }
        let Some(id) = event.window else {
            return Flow::Pass;
        };
        match event.button {
            PointerEvent::BTN_LEFT => cx.run(Command::BeginInteractiveMove(id)),
            PointerEvent::BTN_RIGHT => {
                let Some(win) = cx.window(id) else {
                    return Flow::Pass;
                };
                let edges = Edges::nearest_corner(win.frame, event.position);
                cx.run(Command::BeginInteractiveResize(id, edges));
            }
            _ => return Flow::Pass,
        }
        cx.run(Command::Focus(id));
        Flow::Consume
    }
}

#[cfg(test)]
mod tests {
    use waycore_plugin_api::{PluginConfig, World};

    use super::*;

    fn key(name: &str, alt: bool, logo: bool, shift: bool) -> KeyEvent {
        KeyEvent {
            name: name.into(),
            keysym: 0,
            mods: Modifiers {
                alt,
                logo,
                shift,
                ctrl: false,
            },
            pressed: true,
        }
    }

    fn plugin(toml_text: &str, nested: bool) -> (Keybinds, World, PluginConfig) {
        let table: toml::Table = toml::from_str(toml_text).unwrap();
        let config = PluginConfig::new(table);
        let world = World {
            settings: waycore_plugin_api::Settings { nested },
            focused: Some(waycore_plugin_api::WindowId(7)),
            ..Default::default()
        };
        let mut p = Keybinds::default();
        p.init(&mut Context::new(&world, &config, &mut vec![])).unwrap();
        (p, world, config)
    }

    fn press(p: &mut Keybinds, world: &World, config: &PluginConfig, k: KeyEvent) -> (Flow, Vec<Command>) {
        let mut commands = vec![];
        let flow = p.on_key(&mut Context::new(world, config, &mut commands), &k);
        (flow, commands)
    }

    #[test]
    fn defaults_on_hardware_use_super() {
        let (mut p, w, c) = plugin("", false);
        assert_eq!(
            press(&mut p, &w, &c, key("Return", false, true, false)),
            (Flow::Consume, vec![Command::SpawnTerminal])
        );
        assert_eq!(
            press(&mut p, &w, &c, key("q", false, true, false)).1,
            vec![Command::Close(waycore_plugin_api::WindowId(7))]
        );
        assert_eq!(
            press(&mut p, &w, &c, key("e", false, true, true)).1,
            vec![Command::Quit]
        );
        // Mod+E without Shift is not bound.
        assert_eq!(press(&mut p, &w, &c, key("e", false, true, false)).0, Flow::Pass);
    }

    #[test]
    fn nested_mod_is_alt() {
        let (mut p, w, c) = plugin("", true);
        assert_eq!(
            press(&mut p, &w, &c, key("e", true, false, true)).1,
            vec![Command::Quit]
        );
        assert_eq!(press(&mut p, &w, &c, key("e", false, true, true)).0, Flow::Pass);
    }

    #[test]
    fn config_adds_replaces_and_removes() {
        let (mut p, w, c) = plugin(
            r#"
            [bind]
            "Mod+D" = { spawn = ["fuzzel"] }
            "Mod+Q" = "none"
            "Mod+Enter" = { spawn = ["foot"] }
            "#,
            false,
        );
        assert_eq!(
            press(&mut p, &w, &c, key("d", false, true, false)).1,
            vec![Command::Spawn {
                cmd: vec!["fuzzel".into()],
                env: vec![]
            }]
        );
        assert_eq!(press(&mut p, &w, &c, key("q", false, true, false)).0, Flow::Pass);
        assert_eq!(
            press(&mut p, &w, &c, key("Return", false, true, false)).1,
            vec![Command::Spawn {
                cmd: vec!["foot".into()],
                env: vec![]
            }]
        );
    }

    #[test]
    fn combo_parsing() {
        let c = Combo::parse("Ctrl+Alt+Delete", ModKey::Super).unwrap();
        assert!(c.mods.ctrl && c.mods.alt && !c.mods.logo);
        assert_eq!(c.key, "delete");
        assert!(Combo::parse("Hyper+X", ModKey::Super).is_err());
        assert!(Combo::parse("Mod+", ModKey::Super).is_err());
    }

    #[test]
    fn mod_drag_starts_move() {
        let (mut p, w, c) = plugin("", false);
        let mut commands = vec![];
        let ev = PointerEvent {
            button: PointerEvent::BTN_LEFT,
            pressed: true,
            mods: Modifiers {
                logo: true,
                ..Default::default()
            },
            position: Default::default(),
            window: Some(waycore_plugin_api::WindowId(3)),
        };
        let flow = p.on_pointer(&mut Context::new(&w, &c, &mut commands), &ev);
        assert_eq!(flow, Flow::Consume);
        assert_eq!(
            commands[0],
            Command::BeginInteractiveMove(waycore_plugin_api::WindowId(3))
        );
    }
}
