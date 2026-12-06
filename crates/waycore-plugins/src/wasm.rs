//! Component guests run with bounded fuel and memory, with no WASI imports.
use std::{path::Path, sync::OnceLock};

use anyhow::{Context as _, Result, anyhow, ensure};
use wasmtime::{
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder,
    component::{Component, Linker},
};
use waycore_api as api;

mod legacy {
    wasmtime::component::bindgen!({ path: "../../wit", world: "observer" });
}

mod full {
    wasmtime::component::bindgen!({ path: "../../wit", world: "plugin" });
}

use full::waycore::plugin::types as wit;
pub(super) use full::waycore::plugin::types::Role;

mod convert;

/// Instruction budget for each call, including component instantiation.
const FUEL_PER_CALL: u64 = 1_000_000;

fn engine() -> Result<&'static Engine> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let mut config = Config::new();
            config.wasm_component_model(true).consume_fuel(true);
            Engine::new(&config).map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|err| anyhow!("{err}"))
}

enum Bindings {
    Full(full::Plugin),
    Legacy(legacy::Observer),
}

pub(super) struct WasmPlugin {
    store: Store<StoreLimits>,
    bindings: Bindings,
    role: Role,
}

impl WasmPlugin {
    pub fn load(path: &Path, role: Role) -> Result<Self> {
        let engine = engine()?;
        let component = Component::from_file(engine, path)
            .with_context(|| format!("couldn't load component {}", path.display()))?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(16 * 1024 * 1024)
            .instances(16)
            .memories(8)
            .table_elements(16_384)
            .build();
        let mut store = Store::new(engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(FUEL_PER_CALL)?;
        let linker = Linker::new(engine);
        let bindings =
            if matches!(role, Role::Observer) && component.get_export_index(None, "handle").is_none() {
                Bindings::Legacy(legacy::Observer::instantiate(&mut store, &component, &linker)?)
            } else {
                Bindings::Full(full::Plugin::instantiate(&mut store, &component, &linker)?)
            };
        Ok(Self {
            store,
            bindings,
            role,
        })
    }

    fn call<T>(
        &mut self,
        cx: &mut api::Context,
        hook: wit::Hook,
        decode: impl FnOnce(wit::Decision) -> Result<T>,
    ) -> Result<T> {
        self.store.set_fuel(FUEL_PER_CALL)?;
        let Bindings::Full(bindings) = &self.bindings else {
            return Err(anyhow!("legacy observer only supports event names"));
        };
        let response = bindings
            .call_handle(&mut self.store, &convert::desktop(cx), &hook)?
            .map_err(|err| anyhow!("{err}"))?;
        let value = decode(response.decision)?;
        ensure!(response.commands.len() <= 256, "too many commands from plugin");
        // Validate the entire response before applying any side effects.
        let commands = response
            .commands
            .into_iter()
            .map(convert::command)
            .collect::<Result<Vec<_>>>()?;
        for command in commands {
            cx.run(command);
        }
        Ok(value)
    }
}

// The host's existing hook guard disables a slot when a call fails and
// supplies the normal fallback for that role.
fn hook_result<T>(result: Result<T>) -> T {
    result.unwrap_or_else(|err| panic!("WASM plugin hook failed: {err:#}"))
}

fn unit(decision: wit::Decision) -> Result<()> {
    ensure!(
        matches!(decision, wit::Decision::Unit),
        "expected a unit decision"
    );
    Ok(())
}

impl api::Plugin for WasmPlugin {
    fn init(&mut self, cx: &mut api::Context) -> Result<(), api::PluginError> {
        if matches!(self.bindings, Bindings::Legacy(_)) {
            return Ok(());
        }
        let config = cx.config_table().to_string();
        self.call(cx, wit::Hook::Init((self.role, config)), unit)
            .map_err(|err| api::PluginError(format!("{err:#}")))
    }

    fn on_event(&mut self, cx: &mut api::Context, event: &api::Event) {
        if let Bindings::Legacy(bindings) = &self.bindings {
            hook_result(self.store.set_fuel(FUEL_PER_CALL));
            hook_result(bindings.call_on_event(&mut self.store, event.name()));
        } else {
            hook_result(convert::event(event).and_then(|event| self.call(cx, wit::Hook::Event(event), unit)));
        }
    }

    fn shutdown(&mut self, cx: &mut api::Context) {
        if matches!(self.bindings, Bindings::Full(_)) {
            hook_result(self.call(cx, wit::Hook::Shutdown, unit));
        }
    }
}

impl api::WindowManager for WasmPlugin {
    fn place(&mut self, cx: &mut api::Context, window: &api::WindowInfo) -> api::Placement {
        hook_result(
            self.call(cx, wit::Hook::Place(convert::window(window)), |decision| {
                let wit::Decision::Placement(value) = decision else {
                    return Err(anyhow!("expected placement"));
                };
                convert::placement(value)
            }),
        )
    }

    fn arrange(&mut self, cx: &mut api::Context, output: api::OutputId) -> Vec<(api::WindowId, api::Rect)> {
        hook_result(self.call(cx, wit::Hook::Arrange(output.0), |decision| {
            let wit::Decision::Arrangement(items) = decision else {
                return Err(anyhow!("expected arrangement"));
            };
            items
                .into_iter()
                .map(|(id, rect)| Ok((api::WindowId(id), convert::checked_rect(rect)?)))
                .collect()
        }))
    }

    fn on_request(&mut self, cx: &mut api::Context, request: &api::WindowRequest) -> api::RequestReply {
        hook_result(convert::request(request).and_then(|request| {
            self.call(cx, wit::Hook::Request(request), |decision| match decision {
                wit::Decision::Request(wit::RequestReply::Allow) => Ok(api::RequestReply::Allow),
                wit::Decision::Request(wit::RequestReply::Deny) => Ok(api::RequestReply::Deny),
                _ => Err(anyhow!("expected a window request reply")),
            })
        }))
    }
}

impl api::Decorator for WasmPlugin {
    fn mode(
        &mut self,
        cx: &mut api::Context,
        window: &api::WindowInfo,
        preference: Option<api::DecoMode>,
    ) -> api::DecoMode {
        let input = wit::Hook::Mode((convert::window(window), preference.map(convert::mode)));
        hook_result(self.call(cx, input, |decision| match decision {
            wit::Decision::Mode(mode) => Ok(convert::native_mode(mode)),
            _ => Err(anyhow!("expected decoration mode")),
        }))
    }

    fn layout(&mut self, cx: &mut api::Context, window: &api::WindowInfo) -> api::DecoLayout {
        hook_result(
            self.call(cx, wit::Hook::Layout(convert::window(window)), |decision| {
                let wit::Decision::Layout(layout) = decision else {
                    return Err(anyhow!("expected decoration layout"));
                };
                convert::layout(layout)
            }),
        )
    }

    fn draw(&mut self, cx: &mut api::Context, window: &api::WindowInfo, canvas: &mut api::Canvas) {
        let input = wit::Hook::Draw((convert::window(window), convert::size(canvas.size())));
        let primitives = hook_result(self.call(cx, input, |decision| {
            let wit::Decision::Drawing(primitives) = decision else {
                return Err(anyhow!("expected drawing"));
            };
            ensure!(primitives.len() <= 4096, "too many drawing primitives");
            primitives
                .into_iter()
                .map(convert::primitive)
                .collect::<Result<Vec<_>>>()
        }));
        for primitive in primitives {
            canvas.push(primitive);
        }
    }
}

fn flow(decision: wit::Decision) -> Result<api::Flow> {
    match decision {
        wit::Decision::Flow(wit::Flow::Pass) => Ok(api::Flow::Pass),
        wit::Decision::Flow(wit::Flow::Consume) => Ok(api::Flow::Consume),
        _ => Err(anyhow!("expected input flow")),
    }
}

impl api::InputFilter for WasmPlugin {
    fn on_key(&mut self, cx: &mut api::Context, event: &api::KeyEvent) -> api::Flow {
        hook_result(self.call(cx, wit::Hook::Key(convert::key(event)), flow))
    }

    fn on_pointer(&mut self, cx: &mut api::Context, event: &api::PointerEvent) -> api::Flow {
        hook_result(self.call(cx, wit::Hook::Pointer(convert::pointer(event)), flow))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use waycore_api::{Context, Event, Plugin, PluginConfig, World};

    fn component(body: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(component
            (core module $m
                (memory (export "memory") 1)
                (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 8)
                (func (export "event") (param i32 i32) {body}))
            (core instance $i (instantiate $m))
            (func (export "on-event") (param "event" string)
                (canon lift (core func $i "event") (memory (core memory $i "memory")) (realloc (core func $i "realloc")))))"#
        ))
        .unwrap()
    }

    fn load_bytes(bytes: &[u8]) -> Result<WasmPlugin> {
        let path = std::env::temp_dir().join(format!(
            "waycore-test-{}-{:?}.wasm",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&path, bytes)?;
        let result = WasmPlugin::load(&path, Role::Observer);
        std::fs::remove_file(path)?;
        result
    }

    #[test]
    fn component_receives_event() {
        let mut plugin = load_bytes(&component("")).unwrap();
        let world = World::default();
        let config = PluginConfig::default();
        let mut commands = Vec::new();
        plugin.on_event(&mut Context::new(&world, &config, &mut commands), &Event::Startup);
        assert!(commands.is_empty());
    }

    #[test]
    fn fuel_stops_runaway_component() {
        let mut plugin = load_bytes(&component("(loop $again br $again)")).unwrap();
        let world = World::default();
        let config = PluginConfig::default();
        let mut commands = Vec::new();
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                plugin.on_event(&mut Context::new(&world, &config, &mut commands), &Event::Startup);
            }))
            .is_err()
        );
    }
}
