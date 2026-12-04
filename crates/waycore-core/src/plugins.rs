//! The core side of the plugin system: building snapshots for plugins,
//! asking them for decisions, and (re)loading them from config.
//!
//! The core is *mechanism*: it can map a window anywhere, draw any frame and
//! run any command. The plugins are *policy*: where a window goes, what its
//! frame looks like, what a key does. This module is where the two meet.

use std::{path::Path, time::Duration};

use smithay::{
    desktop::Window,
    input::keyboard::XkbConfig,
    output::Output,
    reexports::{
        calloop::{
            channel,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as XdgDecoMode,
            shell::server::xdg_toplevel,
        },
    },
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};
use waycore_config::{Config, WatchEvent};
use waycore_plugin_api::{
    Command, DecoMode, Event, Insets, OutputId, OutputInfo, Rect, WindowId, WindowInfo, WindowRequest, World,
};
use waycore_plugin_host::{PluginHost, Selection};

use crate::{Waycore, state::window_id};

/// A stable id for an output, stored in its user data on first use.
pub fn output_id(output: &Output) -> OutputId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    *output
        .user_data()
        .get_or_insert(|| OutputId(NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// The app id and title a window's client set.
pub fn toplevel_ids(window: &Window) -> (String, String) {
    if let Some(x11) = window.x11_surface() {
        // X11's WM_CLASS plays the role of the app id.
        return (x11.class(), x11.title());
    }
    let Some(toplevel) = window.toplevel() else {
        return Default::default();
    };
    with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok())
            .map(|data| {
                (
                    data.app_id.clone().unwrap_or_default(),
                    data.title.clone().unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    })
}

fn to_xdg(mode: DecoMode) -> XdgDecoMode {
    match mode {
        DecoMode::ClientSide => XdgDecoMode::ClientSide,
        DecoMode::ServerSide => XdgDecoMode::ServerSide,
    }
}

pub fn from_xdg(mode: XdgDecoMode) -> Option<DecoMode> {
    match mode {
        XdgDecoMode::ClientSide => Some(DecoMode::ClientSide),
        XdgDecoMode::ServerSide => Some(DecoMode::ServerSide),
        _ => None,
    }
}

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
    // ---- Snapshots ----

    /// A plugin's view of one window. Unmapped windows report position (0, 0).
    pub fn window_info(&self, window: &Window) -> Option<WindowInfo> {
        let id = window_id(window)?;
        let (app_id, title) = toplevel_ids(window);
        let rect = self.content_rect(window).unwrap_or_else(|| {
            let size = window.geometry().size;
            Rect::new(0, 0, size.w, size.h)
        });
        let focused = self.focused_window().as_ref() == Some(window);
        Some(WindowInfo {
            id,
            app_id,
            title,
            rect,
            frame: self.insets(window).grow(rect),
            focused,
            maximized: self.windows.get(&id).is_some_and(|m| m.maximized),
            decorations: if self.is_ssd(window) {
                DecoMode::ServerSide
            } else {
                DecoMode::ClientSide
            },
        })
    }

    pub fn output_infos(&self) -> Vec<OutputInfo> {
        self.space
            .outputs()
            .filter_map(|o| {
                let g = self.space.output_geometry(o)?;
                Some(OutputInfo {
                    id: output_id(o),
                    name: o.name(),
                    rect: Rect::new(g.loc.x, g.loc.y, g.size.w, g.size.h),
                    work_area: self.work_area(o),
                })
            })
            .collect()
    }

    /// The read-only snapshot plugins get with every call.
    pub fn world(&self) -> World {
        let cursor = self
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        World {
            windows: self
                .space
                .elements()
                .filter_map(|w| self.window_info(w))
                .collect(),
            outputs: self.output_infos(),
            focused: self.focused_window().as_ref().and_then(window_id),
            cursor: waycore_plugin_api::Point::new(cursor.x as i32, cursor.y as i32),
            settings: waycore_plugin_api::Settings {
                nested: self.backend.is_nested(),
            },
        }
    }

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

    // ---- Loading ----

    /// Loads and starts the plugins chosen in config. Call once at startup,
    /// after the outputs exist.
    pub fn start_plugins(&mut self) {
        self.plugins = PluginHost::load(&self.registry, &selection(&self.config), &self.config.plugin);
        self.with_plugins(|host, world, commands| host.init(world, commands));
        for output in self.output_infos() {
            self.plugins.queue_event(Event::OutputAdded { output });
        }
    }

    /// Stops the plugins and starts them again from the current config.
    fn restart_plugins(&mut self) {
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
    /// again whenever the watch has to move (see [`waycore_config::watch`]):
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
        match waycore_config::watch(&path, move |event| {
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

    // ---- Windows ----

    /// A window committed its first buffer: let the WM place it, show it and
    /// focus it.
    pub fn map_new_window(&mut self, window: Window) {
        let Some(id) = window_id(&window) else { return };
        self.unmapped.retain(|w| w != &window);
        let Some(mut info) = self.window_info(&window) else {
            return;
        };

        // The frame it will get, so the WM places frame + content together.
        let insets = if self.is_ssd(&window) {
            self.with_plugins(|host, world, commands| host.deco_layout(world, commands, &info))
                .map(|l| l.insets)
                .unwrap_or(Insets::ZERO)
        } else {
            Insets::ZERO
        };
        info.frame = insets.grow(info.rect);

        let placement = self.with_plugins(|host, world, commands| host.place(world, commands, &info));
        let position = placement.map(|p| p.position).unwrap_or_else(|| {
            // No window manager (unknown name, or it crashed): top-left corner.
            let area = self.output_infos().first().map(|o| o.rect).unwrap_or_default();
            waycore_plugin_api::Point::new(area.x + 40, area.y + 40)
        });
        let content = Rect::new(
            position.x + insets.left,
            position.y + insets.top,
            info.rect.w,
            info.rect.h,
        );

        let (app_id, title) = toplevel_ids(&window);
        let maximize = self.windows.get_mut(&id).is_some_and(|meta| {
            meta.mapped = true;
            meta.app_id = app_id.clone();
            meta.title = title.clone();
            std::mem::take(&mut meta.maximize_on_map)
        });
        self.place_window(&window, content.x, content.y);
        tracing::info!(%id, %app_id, %title, x = content.x, y = content.y, "window mapped");

        if let Some(size) = placement.and_then(|p| p.size) {
            let frame = Rect::new(position.x, position.y, size.w, size.h);
            self.set_frame(&window, frame);
        }
        if maximize {
            self.set_maximized(&window, true);
        }
        self.focus_window(Some(&window));
        // Draw the frame now, so the event below reports it.
        self.refresh_decorations();
        if let Some(info) = self.window_info(&window) {
            self.plugins.queue_event(Event::WindowOpened { window: info });
        }
        self.rearrange();
    }

    /// A mapped window's title or app id may have changed: tell plugins.
    pub fn check_window_ids(&mut self, window: &Window) {
        let Some(id) = window_id(window) else { return };
        let (app_id, title) = toplevel_ids(window);
        let Some(meta) = self.windows.get_mut(&id).filter(|m| m.mapped) else {
            return;
        };
        let mut events = Vec::new();
        if meta.title != title {
            meta.title = title.clone();
            events.push(Event::WindowTitleChanged { id, title });
        }
        if meta.app_id != app_id {
            meta.app_id = app_id.clone();
            events.push(Event::WindowAppIdChanged { id, app_id });
        }
        events.into_iter().for_each(|e| self.plugins.queue_event(e));
    }

    /// Asks the WM for new frames after windows or outputs changed.
    pub fn rearrange(&mut self) {
        for output in self.output_infos() {
            let frames = self.with_plugins(|host, world, commands| host.arrange(world, commands, output.id));
            self.commands.extend(
                frames
                    .into_iter()
                    .map(|(id, rect)| Command::SetGeometry(id, rect)),
            );
        }
    }

    /// Asks the WM about a client's own request. Allowed without a WM.
    pub fn allow_request(&mut self, req: WindowRequest) -> bool {
        self.with_plugins(|host, world, commands| host.on_request(world, commands, &req))
            == waycore_plugin_api::RequestReply::Allow
    }

    /// Places a window's frame; the app is told the content size.
    pub fn set_frame(&mut self, window: &Window, frame: Rect) {
        let content = self.insets(window).shrink(frame);
        self.space
            .map_element(window.clone(), (content.x, content.y), false);
        self.configure_window(window, content);
        self.queue_redraw();
    }

    /// The insets a window would have with `maximized` set (the decorator may
    /// draw maximized windows differently).
    fn insets_if(&mut self, window: &Window, maximized: bool) -> Insets {
        if !self.is_ssd(window) {
            return Insets::ZERO;
        }
        let Some(mut info) = self.window_info(window) else {
            return Insets::ZERO;
        };
        info.maximized = maximized;
        self.with_plugins(|host, world, commands| host.deco_layout(world, commands, &info))
            .map(|l| l.insets)
            .unwrap_or(Insets::ZERO)
    }

    /// Maximizes a window to its output, or restores its earlier frame.
    pub fn set_maximized(&mut self, window: &Window, maximized: bool) {
        let Some(id) = window_id(window) else { return };
        if self.windows.get(&id).is_none_or(|m| m.maximized == maximized) {
            return;
        }
        let content = if maximized {
            let Some(area) = self.maximize_area(window) else {
                return;
            };
            let restore = self.frame_rect(window);
            let insets = self.insets_if(window, true);
            if let Some(meta) = self.windows.get_mut(&id) {
                meta.restore = restore;
            }
            insets.shrink(area)
        } else {
            let restore = self.windows.get_mut(&id).and_then(|m| m.restore.take());
            let insets = self.insets_if(window, false);
            match restore {
                Some(frame) => insets.shrink(frame),
                // Maximized before it was ever mapped: no earlier frame.
                None => {
                    let c = self.content_rect(window).unwrap_or_default();
                    Rect::new(c.x + 40, c.y + 40, c.w * 2 / 3, c.h * 2 / 3)
                }
            }
        };
        if let Some(meta) = self.windows.get_mut(&id) {
            meta.maximized = maximized;
        }
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| {
                if maximized {
                    s.states.set(xdg_toplevel::State::Maximized);
                } else {
                    s.states.unset(xdg_toplevel::State::Maximized);
                }
            });
        } else if let Some(x11) = window.x11_surface() {
            let _ = x11.set_maximized(maximized);
        }
        self.space
            .map_element(window.clone(), (content.x, content.y), false);
        self.configure_window(window, content);
        self.queue_redraw();
    }

    /// The area a maximized window fills: its output's work area (the
    /// screen minus panels).
    fn maximize_area(&self, window: &Window) -> Option<Rect> {
        let output = self
            .space
            .outputs_for_element(window)
            .first()
            .cloned()
            .or_else(|| self.space.outputs().next().cloned())?;
        Some(self.work_area(&output))
    }

    /// Fits maximized windows to their work area again (a panel appeared,
    /// went away or changed size).
    pub fn refit_maximized(&mut self) {
        let maximized: Vec<Window> = self
            .space
            .elements()
            .filter(|w| {
                window_id(w)
                    .and_then(|id| self.windows.get(&id))
                    .is_some_and(|m| m.maximized)
            })
            .cloned()
            .collect();
        for window in maximized {
            let Some(area) = self.maximize_area(&window) else {
                continue;
            };
            let content = self.insets_if(&window, true).shrink(area);
            self.space
                .map_element(window.clone(), (content.x, content.y), false);
            self.configure_window(&window, content);
        }
        self.queue_redraw();
    }

    // ---- Decoration negotiation ----

    /// Asks the decorator who should draw this window's frame and tells the
    /// app (in its next configure). Only for apps with an xdg-decoration object.
    pub fn apply_deco_mode(&mut self, window: &Window) {
        let Some(id) = window_id(window) else { return };
        if let Some(x11) = window.x11_surface() {
            // X11 apps can't negotiate; an app that draws its own frame says
            // so in its Motif hints (`is_decorated`).
            let pref = x11.is_decorated().then_some(DecoMode::ClientSide);
            let Some(info) = self.window_info(window) else {
                return;
            };
            let mode =
                self.with_plugins(|host, world, commands| host.deco_mode(world, commands, &info, pref));
            self.with_meta(window, |m| m.x11_ssd = mode == DecoMode::ServerSide);
            return;
        }
        let Some(meta) = self.windows.get(&id).filter(|m| m.has_deco_object) else {
            return;
        };
        let pref = meta.client_deco_pref;
        let Some(info) = self.window_info(window) else {
            return;
        };
        let mode = self.with_plugins(|host, world, commands| host.deco_mode(world, commands, &info, pref));
        tracing::debug!(%id, ?pref, ?mode, "decoration mode");
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| s.decoration_mode = Some(to_xdg(mode)));
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
        }
    }

    /// Finds the window for a toplevel and runs `f` on its metadata.
    pub fn with_meta(&mut self, window: &Window, f: impl FnOnce(&mut crate::state::WindowMeta)) {
        if let Some(meta) = window_id(window).and_then(|id| self.windows.get_mut(&id)) {
            f(meta);
        }
    }

    /// The id of the window owning a toplevel surface, for events.
    pub fn id_for(&self, window: Option<&Window>) -> Option<WindowId> {
        window.and_then(window_id)
    }
}
