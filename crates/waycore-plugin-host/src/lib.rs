//! Plugin host for Waycore (DESIGN.md sections 5 and 6).
//!
//! - A [`Registry`] knows every built-in plugin by name. The binary fills it;
//!   the core never names a plugin itself.
//! - A [`PluginHost`] holds the plugins selected in `config.toml`: one window
//!   manager, at most one decorator, input filters in priority order, and
//!   observers. It calls their hooks and queues events for them.
//! - **Panic isolation.** Every hook runs inside `catch_unwind`. A plugin that
//!   panics is logged and disabled; the session keeps running. A missing or
//!   disabled window manager means the core falls back to its own simple
//!   placement; a missing decorator means no server-side decorations.
//!
//! Later this crate also hosts WASM plugins via `wasmtime`.
//!
//! Like the API crate, the host never depends on Smithay.

use std::{
    collections::{BTreeMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
};

use waycore_plugin_api::{
    API_VERSION, Canvas, Command, Context, DecoLayout, DecoMode, Decorator, Event, Flow, InputFilter,
    KeyEvent, OutputId, Placement, Plugin, PluginConfig, PointerEvent, Rect, RequestReply, WindowId,
    WindowInfo, WindowManager, WindowRequest, World,
};

type Factory<T> = Box<dyn Fn() -> Box<T>>;

/// Every plugin Waycore knows, by name and role.
#[derive(Default)]
pub struct Registry {
    wms: BTreeMap<String, Factory<dyn WindowManager>>,
    decorators: BTreeMap<String, Factory<dyn Decorator>>,
    filters: BTreeMap<String, Factory<dyn InputFilter>>,
    observers: BTreeMap<String, Factory<dyn Plugin>>,
}

impl Registry {
    pub fn add_wm<P: WindowManager + Default>(&mut self) {
        let name = P::default().info().name.to_string();
        self.wms.insert(name, Box::new(|| Box::new(P::default())));
    }

    pub fn add_decorator<P: Decorator + Default>(&mut self) {
        let name = P::default().info().name.to_string();
        self.decorators.insert(name, Box::new(|| Box::new(P::default())));
    }

    pub fn add_input_filter<P: InputFilter + Default>(&mut self) {
        let name = P::default().info().name.to_string();
        self.filters.insert(name, Box::new(|| Box::new(P::default())));
    }

    pub fn add_observer<P: Plugin + Default>(&mut self) {
        let name = P::default().info().name.to_string();
        self.observers.insert(name, Box::new(|| Box::new(P::default())));
    }

    fn names<T: ?Sized>(map: &BTreeMap<String, Factory<T>>) -> String {
        map.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}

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
struct Slot<T: ?Sized> {
    name: String,
    config: PluginConfig,
    plugin: Box<T>,
}

/// The loaded plugins.
pub struct PluginHost {
    wm: Option<Slot<dyn WindowManager>>,
    decorator: Option<Slot<dyn Decorator>>,
    filters: Vec<Slot<dyn InputFilter>>,
    observers: Vec<Slot<dyn Plugin>>,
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
fn call_opt<T: ?Sized, R>(
    slot: &mut Option<Slot<T>>,
    hook: &str,
    world: &World,
    commands: &mut Vec<Command>,
    f: impl FnOnce(&mut T, &mut Context) -> R,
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
fn call_each<T: ?Sized>(
    slots: &mut Vec<Slot<T>>,
    hook: &str,
    world: &World,
    commands: &mut Vec<Command>,
    mut f: impl FnMut(&mut T, &mut Context) -> bool,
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

fn check_version(name: &str, info: (u32, u32)) -> bool {
    if info.0 != API_VERSION.0 {
        tracing::error!(
            plugin = name,
            built_for = ?info,
            host = ?API_VERSION,
            "plugin was built for another API major version; not loading it"
        );
        return false;
    }
    true
}

impl PluginHost {
    /// Creates the selected plugins (but doesn't `init` them yet).
    ///
    /// `configs` maps plugin names to their `[plugin.<name>]` tables. Unknown
    /// names are logged and skipped; an unknown window manager falls back to
    /// none (the core's built-in placement).
    pub fn load(registry: &Registry, selection: &Selection, configs: &BTreeMap<String, toml::Table>) -> Self {
        fn make<T: ?Sized + Plugin>(
            role: &str,
            map: &BTreeMap<String, Factory<T>>,
            name: &str,
            configs: &BTreeMap<String, toml::Table>,
        ) -> Option<Slot<T>> {
            let Some(factory) = map.get(name) else {
                tracing::error!(role, name, available = %Registry::names(map), "unknown plugin");
                return None;
            };
            let plugin = guarded(name, "create", factory)?;
            if !check_version(name, plugin.info().api_version) {
                return None;
            }
            Some(Slot {
                name: name.to_string(),
                config: PluginConfig::new(configs.get(name).cloned().unwrap_or_default()),
                plugin,
            })
        }

        let wm = make("wm", &registry.wms, &selection.wm, configs);
        let decorator = selection
            .decorator
            .as_deref()
            .filter(|n| *n != "none")
            .and_then(|n| make("decorator", &registry.decorators, n, configs));
        let filters = selection
            .input_filters
            .iter()
            .filter_map(|n| make("input filter", &registry.filters, n, configs))
            .collect();
        let observers = selection
            .observers
            .iter()
            .filter_map(|n| make("observer", &registry.observers, n, configs))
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
        fn init_one<T: ?Sized + Plugin>(
            slot: &mut Slot<T>,
            world: &World,
            commands: &mut Vec<Command>,
        ) -> bool {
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

#[cfg(test)]
mod tests {
    use waycore_plugin_api::{PluginInfo, Point};

    use super::*;

    fn info(name: &'static str) -> PluginInfo {
        PluginInfo {
            name,
            version: "0",
            api_version: API_VERSION,
        }
    }

    #[derive(Default)]
    struct Fixed;
    impl Plugin for Fixed {
        fn info(&self) -> PluginInfo {
            info("fixed")
        }
    }
    impl WindowManager for Fixed {
        fn place(&mut self, _: &mut Context, _: &WindowInfo) -> Placement {
            Placement {
                position: Point::new(1, 2),
                size: None,
            }
        }
    }

    #[derive(Default)]
    struct Panicky;
    impl Plugin for Panicky {
        fn info(&self) -> PluginInfo {
            info("panicky")
        }
    }
    impl WindowManager for Panicky {
        fn place(&mut self, _: &mut Context, _: &WindowInfo) -> Placement {
            panic!("boom")
        }
    }

    #[derive(Default)]
    struct EatAll;
    impl Plugin for EatAll {
        fn info(&self) -> PluginInfo {
            info("eat-all")
        }
    }
    impl InputFilter for EatAll {
        fn on_key(&mut self, cx: &mut Context, _: &KeyEvent) -> Flow {
            cx.run(Command::Quit);
            Flow::Consume
        }
    }

    fn registry() -> Registry {
        let mut r = Registry::default();
        r.add_wm::<Fixed>();
        r.add_wm::<Panicky>();
        r.add_input_filter::<EatAll>();
        r
    }

    fn selection(wm: &str, filters: &[&str]) -> Selection {
        Selection {
            wm: wm.into(),
            decorator: None,
            input_filters: filters.iter().map(|s| s.to_string()).collect(),
            observers: vec![],
        }
    }

    fn window() -> WindowInfo {
        WindowInfo {
            id: WindowId(1),
            app_id: String::new(),
            title: String::new(),
            rect: Rect::default(),
            frame: Rect::default(),
            focused: false,
            maximized: false,
            decorations: DecoMode::ClientSide,
        }
    }

    #[test]
    fn selected_wm_places() {
        let mut host = PluginHost::load(&registry(), &selection("fixed", &[]), &BTreeMap::new());
        let p = host.place(&World::default(), &mut vec![], &window()).unwrap();
        assert_eq!(p.position, Point::new(1, 2));
    }

    #[test]
    fn panicking_wm_is_disabled_not_fatal() {
        let mut host = PluginHost::load(&registry(), &selection("panicky", &[]), &BTreeMap::new());
        // Silence the default panic message in test output.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let first = host.place(&World::default(), &mut vec![], &window());
        std::panic::set_hook(hook);
        assert_eq!(first, None);
        assert!(host.names().is_empty(), "the panicking WM was unloaded");
    }

    #[test]
    fn unknown_plugins_are_skipped() {
        let host = PluginHost::load(&registry(), &selection("nope", &["also-nope"]), &BTreeMap::new());
        assert!(host.names().is_empty());
    }

    #[test]
    fn filters_consume_and_issue_commands() {
        let mut host = PluginHost::load(&registry(), &selection("fixed", &["eat-all"]), &BTreeMap::new());
        let mut commands = vec![];
        let key = KeyEvent {
            name: "a".into(),
            keysym: 0x61,
            mods: Default::default(),
            pressed: true,
        };
        assert_eq!(host.on_key(&World::default(), &mut commands, &key), Flow::Consume);
        assert_eq!(commands, vec![Command::Quit]);
    }

    #[test]
    fn events_are_delivered_once() {
        let mut host = PluginHost::load(&registry(), &selection("fixed", &[]), &BTreeMap::new());
        host.init(&World::default(), &mut vec![]);
        let events = host.dispatch_events(&World::default(), &mut vec![]);
        assert_eq!(events, vec![Event::Startup]);
        assert!(!host.has_events());
    }
}
