//! Find, load, initialize and restart configured plugin components.

use std::path::Path;

use crate::config::Config;
use smithay::desktop::Window;
use waycore_api::Event;
use waycore_plugins::{PluginHost, Selection};

use crate::Waycore;

fn selection(config: &Config) -> Selection {
    let p = &config.plugins;
    Selection {
        wm: p.wm.clone(),
        decorator: Some(p.decorator.clone()),
        input_filters: p.input_filters.clone(),
        observers: p.observers.clone(),
    }
}

impl Waycore {
    /// Loads and starts the plugins chosen in config. Call once at startup,
    /// after the outputs exist.
    pub fn start_plugins(&mut self) {
        let mut directories = Vec::new();
        if let Some(path) = self.config_path.as_deref().and_then(Path::parent) {
            directories.push(path.join("plugins"));
        }
        if let Some(path) = std::env::var_os("WAYCORE_PLUGIN_DIR") {
            directories.push(path.into());
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(bin_dir) = exe.parent()
        {
            directories.push(bin_dir.join("../share/waycore/plugins"));
            directories.push(bin_dir.join("../plugins"));
        }
        self.plugins = PluginHost::load(&directories, &selection(&self.config), &self.config.plugin);
        self.with_plugins(|host, world, commands| host.init(world, commands));
        for output in self.output_infos() {
            self.plugins.queue_event(Event::OutputAdded { output });
        }
    }

    /// Stops the plugins and starts them again from the current config.
    pub(in crate::integration) fn restart_plugins(&mut self) {
        self.with_plugins(|host, world, commands| host.shutdown(world, commands));
        self.start_plugins();
        // The decorator may have changed (or gone): redraw every frame and
        // tell every app again who draws its title bar.
        for meta in self.windows.values_mut() {
            meta.decoration = None;
        }
        let windows: Vec<Window> = self.space.elements().chain(&self.unmapped).cloned().collect();
        for window in windows {
            self.apply_deco_mode(&window);
        }
        self.queue_redraw();
    }
}
