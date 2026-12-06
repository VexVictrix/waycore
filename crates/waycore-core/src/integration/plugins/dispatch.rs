//! Queue plugin commands and dispatch events through the plugin host.

use waycore_api::{Command, World};
use waycore_plugins::PluginHost;

use crate::Waycore;

impl Waycore {
    /// Calls into the plugin host with a fresh snapshot. Commands the plugins
    /// issue are queued and applied later in this event-loop iteration.
    pub fn with_plugins<R>(&mut self, f: impl FnOnce(&mut PluginHost, &World, &mut Vec<Command>) -> R) -> R {
        let world = self.world();
        let mut commands = Vec::new();
        let result = f(&mut self.plugins, &world, &mut commands);
        self.commands.extend(commands);
        result
    }

    /// Delivers queued events to plugins and IPC subscribers.
    pub fn dispatch_plugin_events(&mut self) {
        let events = self.with_plugins(|host, world, commands| host.dispatch_events(world, commands));
        self.ipc_broadcast(&events);
    }
}
