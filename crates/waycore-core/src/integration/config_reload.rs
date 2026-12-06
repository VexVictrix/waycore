//! Apply config changes and bridge filesystem notifications into calloop.

use std::{path::Path, time::Duration};

use crate::config::{Config, WatchEvent};
use smithay::{
    input::keyboard::XkbConfig,
    reexports::calloop::{
        channel,
        timer::{TimeoutAction, Timer},
    },
};
use waycore_api::Event;

use crate::Waycore;

impl Waycore {
    /// Reads the config file again. A broken file is reported and ignored:
    /// the running config stays.
    pub fn reload_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            tracing::warn!("no config file path; nothing to reload");
            return;
        };
        let config = match Config::try_load(&path, self.desktop.config_defaults()) {
            Ok(config) => config,
            Err(err) => {
                tracing::error!("{err}\nKeeping the current config.");
                return;
            }
        };
        let old = std::mem::replace(&mut self.config, config);
        if old.input.keyboard != self.config.input.keyboard {
            self.apply_keyboard_config();
        }
        if old.input != self.config.input {
            self.backend.apply_input_config(&self.config.input);
        }
        if old.clipboard.primary_selection != self.config.clipboard.primary_selection {
            self.set_primary_selection(self.config.clipboard.primary_selection);
        }
        // Overrides from SetOutputConfig last until the file is reloaded.
        self.output_overrides.clear();
        self.apply_output_layout();
        self.restart_plugins();
        self.plugins.queue_event(Event::ConfigReloaded);
        tracing::info!(path = %path.display(), "config reloaded");
    }

    /// Turns middle-click paste on or off live (decision 11).
    ///
    /// Off: the global is disabled, so no app can start using it, and no app
    /// gets primary-selection focus, so none can read it. Apps that bound it
    /// earlier keep their (now inert) objects. On: a fresh global.
    pub fn set_primary_selection(&mut self, enabled: bool) {
        use smithay::wayland::selection::primary_selection::{PrimarySelectionState, set_primary_focus};
        if enabled == self.primary_selection_enabled {
            return;
        }
        if let Some(old) = &self.primary_selection_state {
            self.display_handle.disable_global::<Self>(old.global());
        }
        if enabled {
            self.primary_selection_state = Some(PrimarySelectionState::new::<Self>(&self.display_handle));
            self.primary_selection_enabled = true;
            let client = self
                .seat
                .get_keyboard()
                .and_then(|k| k.current_focus())
                .and_then(|focus| {
                    use smithay::wayland::seat::WaylandFocus as _;
                    let surface = focus.wl_surface()?;
                    self.display_handle
                        .get_client(smithay::reexports::wayland_server::Resource::id(&*surface))
                        .ok()
                });
            set_primary_focus(&self.display_handle, &self.seat, client);
        } else {
            self.primary_selection_enabled = false;
            smithay::wayland::selection::primary_selection::clear_primary_selection(
                &self.display_handle,
                &self.seat,
            );
            self.clear_x11_primary();
            set_primary_focus(&self.display_handle, &self.seat, None);
        }
        tracing::info!(enabled, "middle-click paste");
    }

    fn apply_keyboard_config(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let kb = self.config.input.keyboard.clone();
        let xkb = XkbConfig {
            rules: &kb.xkb_rules,
            model: &kb.xkb_model,
            layout: &kb.xkb_layout,
            variant: &kb.xkb_variant,
            options: (!kb.xkb_options.is_empty()).then(|| kb.xkb_options.clone()),
        };
        if let Err(err) = keyboard.set_xkb_config(self, xkb) {
            tracing::error!(?err, "invalid keyboard layout in config; keeping the current one");
        }
        keyboard.change_repeat_info(kb.repeat_rate, kb.repeat_delay);
    }

    /// Watches the config file and reloads when it changes. Also called
    /// again whenever the watch has to move (see [`crate::config::watch`]):
    /// a config folder created after startup is picked up.
    pub fn watch_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        // Drop the old watch first: its channel source goes away with it.
        self.config_watcher = None;
        if let Some(token) = self.config_watch_source.take() {
            self.loop_handle.remove(token);
        }
        // notify reports changes on its own thread; a calloop channel hands
        // them to the event loop.
        let (sender, receiver) = channel::channel::<WatchEvent>();
        match self
            .loop_handle
            .insert_source(receiver, |event, _, state| match event {
                channel::Event::Msg(WatchEvent::Changed) => state.schedule_config_reload(),
                channel::Event::Msg(WatchEvent::Rearm) => {
                    state.watch_config();
                    // The file may have been created before the new watch began.
                    if state.config_path.as_deref().is_some_and(Path::exists) {
                        state.schedule_config_reload();
                    }
                }
                channel::Event::Closed => {}
            }) {
            Ok(token) => self.config_watch_source = Some(token),
            Err(err) => {
                tracing::warn!(%err, "can't watch the config file");
                return;
            }
        }
        match crate::config::watch(&path, move |event| {
            let _ = sender.send(event);
        }) {
            Ok(watcher) => {
                if watcher.watched_dir() == path.parent().unwrap_or(Path::new("")) {
                    tracing::info!(path = %path.display(), "watching the config file for changes");
                } else {
                    tracing::info!(
                        path = %path.display(),
                        waiting_in = %watcher.watched_dir().display(),
                        "config folder doesn't exist yet; watching for it to appear"
                    );
                }
                self.config_watcher = Some(watcher);
            }
            Err(err) => tracing::info!(%err, path = %path.display(), "not watching the config file"),
        }
    }

    /// Reloads shortly, once: one save causes several file events.
    fn schedule_config_reload(&mut self) {
        if std::mem::replace(&mut self.reload_pending, true) {
            return;
        }
        let timer = Timer::from_duration(Duration::from_millis(150));
        let result = self.loop_handle.insert_source(timer, |_, _, state| {
            state.reload_pending = false;
            state.reload_config();
            TimeoutAction::Drop
        });
        if let Err(err) = result {
            self.reload_pending = false;
            tracing::warn!(%err, "can't schedule the config reload");
        }
    }
}
