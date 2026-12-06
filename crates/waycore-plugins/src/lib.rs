//! Plugin host for Waycore (DESIGN.md sections 5 and 6).
//!
//! - A [`PluginHost`] holds the plugins selected in `config.toml`: one window
//!   manager, at most one decorator, input filters in priority order, and
//!   observers. It calls their hooks and queues events for them.
//! - **Panic isolation.** Every hook runs inside `catch_unwind`. A plugin that
//!   panics is logged and disabled; the session keeps running. A missing or
//!   disabled window manager means the core falls back to its own simple
//!   placement; a missing decorator means no server-side decorations.
//!
//! All plugins are loaded as WebAssembly components.
//!
//! Like the API crate, the host never depends on Smithay.

mod wasm;

use std::{
    collections::{BTreeMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
};

use waycore_api::{
    Canvas, Command, Context, DecoLayout, DecoMode, Decorator, Event, Flow, InputFilter, KeyEvent, OutputId,
    Placement, Plugin, PluginConfig, PointerEvent, Rect, RequestReply, WindowId, WindowInfo, WindowManager,
    WindowRequest, World,
};

/// Which plugins to load (the `[plugins]` table of the config).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub wm: String,
    /// `None` or `"none"`: no server-side decorations at all.
    pub decorator: Option<String>,
    /// Highest priority first.
    pub input_filters: Vec<String>,
    pub observers: Vec<String>,
}

/// One loaded plugin with its config.
struct Slot {
    name: String,
    config: PluginConfig,
    plugin: wasm::WasmPlugin,
}

/// The loaded plugins.
pub struct PluginHost {
    wm: Option<Slot>,
    decorator: Option<Slot>,
    filters: Vec<Slot>,
    observers: Vec<Slot>,
    events: VecDeque<Event>,
}

/// Runs a plugin hook, turning a panic into `None`.
fn guarded<R>(name: &str, hook: &str, f: impl FnOnce() -> R) -> Option<R> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => Some(result),
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            tracing::error!(plugin = name, hook, %msg, "plugin panicked; disabling it");
            None
        }
    }
}

/// Calls `f` on the plugin in `slot`; disables the slot if it panics.
fn call_opt<R>(
    slot: &mut Option<Slot>,
    hook: &str,
    world: &World,
    commands: &mut Vec<Command>,
    f: impl FnOnce(&mut wasm::WasmPlugin, &mut Context) -> R,
) -> Option<R> {
    let s = slot.as_mut()?;
    let mut cx = Context::new(world, &s.config, commands);
    let result = guarded(&s.name, hook, || f(&mut s.plugin, &mut cx));
    if result.is_none() {
        *slot = None;
    }
    result
}

/// Calls `f` on every plugin in `slots` in order; removes those that panic.
/// Stops early when `f` returns `Flow::Consume`-like `true`.
fn call_each(
    slots: &mut Vec<Slot>,
    hook: &str,
    world: &World,
    commands: &mut Vec<Command>,
    mut f: impl FnMut(&mut wasm::WasmPlugin, &mut Context) -> bool,
) -> bool {
    let mut stopped = false;
    slots.retain_mut(|s| {
        if stopped {
            return true;
        }
        let mut cx = Context::new(world, &s.config, commands);
        match guarded(&s.name, hook, || f(&mut s.plugin, &mut cx)) {
            Some(stop) => {
                stopped = stop;
                true
            }
            None => false,
        }
    });
    stopped
}

impl PluginHost {
    /// Loads the configured components. Short names resolve to a file in the
    /// supplied directories, in order. A `wasm:` entry names a file directly.
    pub fn load(
        directories: &[std::path::PathBuf],
        selection: &Selection,
        configs: &BTreeMap<String, toml::Table>,
    ) -> Self {
        fn select(
            directories: &[std::path::PathBuf],
            role: wasm::Role,
            name: &str,
            configs: &BTreeMap<String, toml::Table>,
        ) -> Option<Slot> {
            if name == "none" {
                return None;
            }
            let path = if let Some(path) = name.strip_prefix("wasm:") {
                Some(std::path::PathBuf::from(path))
            } else if !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                directories
                    .iter()
                    .map(|dir| dir.join(format!("{name}.wasm")))
                    .find(|path| path.is_file())
            } else {
                None
            };
            let Some(path) = path else {
                tracing::error!(plugin = name, ?directories, "WASM plugin file not found");
                return None;
            };
            match wasm::WasmPlugin::load(&path, role) {
                Ok(plugin) => Some(Slot {
                    name: name.to_string(),
                    config: PluginConfig::new(configs.get(name).cloned().unwrap_or_default()),
                    plugin,
                }),
                Err(err) => {
                    tracing::error!(plugin = name, ?role, error = %format!("{err:#}"), "couldn't load WASM plugin");
                    None
                }
            }
        }

        let wm = select(directories, wasm::Role::WindowManager, &selection.wm, configs);
        let decorator = selection
            .decorator
            .as_deref()
            .and_then(|name| select(directories, wasm::Role::Decorator, name, configs));
        let filters = selection
            .input_filters
            .iter()
            .filter_map(|name| select(directories, wasm::Role::InputFilter, name, configs))
            .collect();
        let observers = selection
            .observers
            .iter()
            .filter_map(|name| select(directories, wasm::Role::Observer, name, configs))
            .collect();
        let host = Self {
            wm,
            decorator,
            filters,
            observers,
            events: VecDeque::new(),
        };
        tracing::info!(plugins = ?host.names(), "plugins loaded");
        host
    }

    /// An empty host: no plugins at all.
    pub fn empty() -> Self {
        Self {
            wm: None,
            decorator: None,
            filters: Vec::new(),
            observers: Vec::new(),
            events: VecDeque::new(),
        }
    }

    /// Names of the loaded plugins.
    pub fn names(&self) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(self.wm.iter().map(|s| s.name.clone()));
        names.extend(self.decorator.iter().map(|s| s.name.clone()));
        names.extend(self.filters.iter().map(|s| s.name.clone()));
        names.extend(self.observers.iter().map(|s| s.name.clone()));
        names
    }

    pub fn has_decorator(&self) -> bool {
        self.decorator.is_some()
    }

    /// Calls every plugin's `init`. A plugin whose `init` fails or panics is
    /// unloaded. Queues [`Event::Startup`].
    pub fn init(&mut self, world: &World, commands: &mut Vec<Command>) {
        fn init_one(slot: &mut Slot, world: &World, commands: &mut Vec<Command>) -> bool {
            let mut cx = Context::new(world, &slot.config, commands);
            match guarded(&slot.name, "init", || slot.plugin.init(&mut cx)) {
                Some(Ok(())) => true,
                Some(Err(err)) => {
                    tracing::error!(plugin = slot.name, %err, "plugin failed to start; unloading it");
                    false
                }
                None => false,
            }
        }
        if let Some(s) = &mut self.wm
            && !init_one(s, world, commands)
        {
            self.wm = None;
        }
        if let Some(s) = &mut self.decorator
            && !init_one(s, world, commands)
        {
            self.decorator = None;
        }
        self.filters.retain_mut(|s| init_one(s, world, commands));
        self.observers.retain_mut(|s| init_one(s, world, commands));
        self.events.push_back(Event::Startup);
    }

    /// Calls every plugin's `shutdown`.
    pub fn shutdown(&mut self, world: &World, commands: &mut Vec<Command>) {
        call_opt(&mut self.wm, "shutdown", world, commands, |p, cx| p.shutdown(cx));
        call_opt(&mut self.decorator, "shutdown", world, commands, |p, cx| {
            p.shutdown(cx)
        });
        call_each(&mut self.filters, "shutdown", world, commands, |p, cx| {
            p.shutdown(cx);
            false
        });
        call_each(&mut self.observers, "shutdown", world, commands, |p, cx| {
            p.shutdown(cx);
            false
        });
    }

    // ---- Window manager ----

    /// `None`: no window manager; the core places the window itself.
    pub fn place(
        &mut self,
        world: &World,
        commands: &mut Vec<Command>,
        win: &WindowInfo,
    ) -> Option<Placement> {
        call_opt(&mut self.wm, "place", world, commands, |p, cx| p.place(cx, win))
    }

    pub fn arrange(
        &mut self,
        world: &World,
        commands: &mut Vec<Command>,
        output: OutputId,
    ) -> Vec<(WindowId, Rect)> {
        call_opt(&mut self.wm, "arrange", world, commands, |p, cx| {
            p.arrange(cx, output)
        })
        .unwrap_or_default()
    }

    /// Without a window manager every request is allowed.
    pub fn on_request(
        &mut self,
        world: &World,
        commands: &mut Vec<Command>,
        req: &WindowRequest,
    ) -> RequestReply {
        call_opt(&mut self.wm, "on_request", world, commands, |p, cx| {
            p.on_request(cx, req)
        })
        .unwrap_or(RequestReply::Allow)
    }

    // ---- Decorator ----

    /// Without a decorator every window draws its own decorations.
    pub fn deco_mode(
        &mut self,
        world: &World,
        commands: &mut Vec<Command>,
        win: &WindowInfo,
        client_pref: Option<DecoMode>,
    ) -> DecoMode {
        call_opt(&mut self.decorator, "mode", world, commands, |p, cx| {
            p.mode(cx, win, client_pref)
        })
        .unwrap_or(DecoMode::ClientSide)
    }

    pub fn deco_layout(
        &mut self,
        world: &World,
        commands: &mut Vec<Command>,
        win: &WindowInfo,
    ) -> Option<DecoLayout> {
        call_opt(&mut self.decorator, "layout", world, commands, |p, cx| {
            p.layout(cx, win)
        })
    }

    pub fn deco_draw(
        &mut self,
        world: &World,
        commands: &mut Vec<Command>,
        win: &WindowInfo,
        canvas: &mut Canvas,
    ) -> bool {
        call_opt(&mut self.decorator, "draw", world, commands, |p, cx| {
            p.draw(cx, win, canvas)
        })
        .is_some()
    }

    // ---- Input filters ----

    /// Runs the filters in priority order until one consumes the key.
    pub fn on_key(&mut self, world: &World, commands: &mut Vec<Command>, key: &KeyEvent) -> Flow {
        let consumed = call_each(&mut self.filters, "on_key", world, commands, |p, cx| {
            p.on_key(cx, key) == Flow::Consume
        });
        if consumed { Flow::Consume } else { Flow::Pass }
    }

    pub fn on_pointer(&mut self, world: &World, commands: &mut Vec<Command>, event: &PointerEvent) -> Flow {
        let consumed = call_each(&mut self.filters, "on_pointer", world, commands, |p, cx| {
            p.on_pointer(cx, event) == Flow::Consume
        });
        if consumed { Flow::Consume } else { Flow::Pass }
    }

    // ---- Events ----

    /// Queues an event for delivery in [`PluginHost::dispatch_events`].
    pub fn queue_event(&mut self, event: Event) {
        self.events.push_back(event);
    }

    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    /// Delivers all queued events to every plugin, and returns them (the core
    /// forwards them to IPC subscribers).
    pub fn dispatch_events(&mut self, world: &World, commands: &mut Vec<Command>) -> Vec<Event> {
        let events: Vec<Event> = self.events.drain(..).collect();
        for event in &events {
            call_opt(&mut self.wm, "on_event", world, commands, |p, cx| {
                p.on_event(cx, event)
            });
            call_opt(&mut self.decorator, "on_event", world, commands, |p, cx| {
                p.on_event(cx, event)
            });
            call_each(&mut self.filters, "on_event", world, commands, |p, cx| {
                p.on_event(cx, event);
                false
            });
            call_each(&mut self.observers, "on_event", world, commands, |p, cx| {
                p.on_event(cx, event);
                false
            });
        }
        events
    }
}
