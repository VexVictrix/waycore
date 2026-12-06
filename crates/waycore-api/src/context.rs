//! [`Context`]: a plugin's handle to the compositor.

use serde::de::DeserializeOwned;

use crate::{Command, OutputInfo, Point, WindowId, WindowInfo};

/// A read-only snapshot of the compositor, built by the core before it calls
/// into plugins. Plugins never hold references into compositor state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct World {
    /// All mapped windows, bottom to top (the last one is on top).
    pub windows: Vec<WindowInfo>,
    pub outputs: Vec<crate::OutputInfo>,
    pub focused: Option<WindowId>,
    pub cursor: Point,
    pub settings: Settings,
}

/// Session-wide facts plugins may need.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// Waycore runs as a window inside another desktop. Keybinding plugins
    /// use this to pick the Mod key (Alt nested, Super on hardware).
    pub nested: bool,
}

/// A plugin's own table from the config file, `[plugin.<name>]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginConfig(toml::Table);

impl PluginConfig {
    pub fn new(table: toml::Table) -> Self {
        Self(table)
    }

    /// Deserializes the table into the plugin's config type. Missing keys use
    /// the type's `#[serde(default)]`s.
    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, toml::de::Error> {
        toml::Value::Table(self.0.clone()).try_into()
    }
}

/// What a plugin hook receives: the world snapshot, its own config, and a
/// queue for commands.
pub struct Context<'a> {
    world: &'a World,
    config: &'a PluginConfig,
    commands: &'a mut Vec<Command>,
}

impl<'a> Context<'a> {
    /// Built by the plugin host for every call. Plugins don't need this.
    pub fn new(world: &'a World, config: &'a PluginConfig, commands: &'a mut Vec<Command>) -> Self {
        Self {
            world,
            config,
            commands,
        }
    }

    /// All mapped windows, bottom to top.
    pub fn windows(&self) -> &[WindowInfo] {
        &self.world.windows
    }

    pub fn window(&self, id: WindowId) -> Option<&WindowInfo> {
        self.world.windows.iter().find(|w| w.id == id)
    }

    pub fn outputs(&self) -> &[OutputInfo] {
        &self.world.outputs
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.world.focused
    }

    pub fn cursor_position(&self) -> Point {
        self.world.cursor
    }

    pub fn settings(&self) -> &Settings {
        &self.world.settings
    }

    /// The output under the cursor, or else the first one.
    pub fn active_output(&self) -> Option<&OutputInfo> {
        let outputs = &self.world.outputs;
        outputs
            .iter()
            .find(|o| o.rect.contains(self.world.cursor))
            .or_else(|| outputs.first())
    }

    /// This plugin's config table, deserialized. See [`PluginConfig::parse`].
    pub fn config<T: DeserializeOwned>(&self) -> Result<T, toml::de::Error> {
        self.config.parse()
    }

    /// The original TOML table, including keys unknown to the host.
    pub fn config_table(&self) -> &toml::Table {
        &self.config.0
    }

    /// Queues a command. It is applied after the current hook returns.
    pub fn run(&mut self, command: Command) {
        self.commands.push(command);
    }
}
