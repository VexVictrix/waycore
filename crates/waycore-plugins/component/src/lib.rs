//! Guest-side adapter for the bundled plugin policies.
#![cfg(target_arch = "wasm32")]

use std::cell::RefCell;

use api::Plugin as _;
use waycore_api as api;

wit_bindgen::generate!({ path: "../../../wit", world: "plugin" });
use waycore::plugin::types as wit;

#[cfg(feature = "floating")]
type Policy = waycore_wm_floating::Floating;
#[cfg(feature = "cascade")]
type Policy = waycore_wm_floating::Cascade;
#[cfg(feature = "decorator")]
type Policy = waycore_deco_basic::DecoBasic;
#[cfg(feature = "keybinds")]
type Policy = waycore_keybinds::Keybinds;

#[cfg(any(feature = "floating", feature = "cascade"))]
const ROLE: wit::Role = wit::Role::WindowManager;
#[cfg(feature = "decorator")]
const ROLE: wit::Role = wit::Role::Decorator;
#[cfg(feature = "keybinds")]
const ROLE: wit::Role = wit::Role::InputFilter;

#[cfg(feature = "decorator")]
use api::Decorator as _;
#[cfg(feature = "keybinds")]
use api::InputFilter as _;
#[cfg(any(feature = "floating", feature = "cascade"))]
use api::WindowManager as _;

#[derive(Default)]
struct GuestState {
    policy: Policy,
    config: api::PluginConfig,
}

thread_local! {
    static STATE: RefCell<GuestState> = RefCell::new(GuestState::default());
}

struct Component;

impl Guest for Component {
    fn handle(state: wit::DesktopState, hook: wit::Hook) -> Result<wit::Response, String> {
        STATE.with_borrow_mut(|guest| guest.handle(state, hook))
    }
}

impl GuestState {
    fn handle(&mut self, state: wit::DesktopState, hook: wit::Hook) -> Result<wit::Response, String> {
        if let wit::Hook::Init((role, ref config)) = hook {
            if std::mem::discriminant(&role) != std::mem::discriminant(&ROLE) {
                return Err("component was selected for the wrong role".into());
            }
            self.config =
                api::PluginConfig::new(config.parse().map_err(|err: toml::de::Error| err.to_string())?);
        }
        let world = world(state);
        let mut commands = Vec::new();
        let mut cx = api::Context::new(&world, &self.config, &mut commands);
        use wit::{Decision, Hook};
        let decision = match hook {
            Hook::Init(_) => {
                self.policy.init(&mut cx).map_err(|err| err.to_string())?;
                Decision::Unit
            }
            // The bundled policies are driven by role hooks.
            Hook::Event(_) => Decision::Unit,
            Hook::Shutdown => {
                self.policy.shutdown(&mut cx);
                Decision::Unit
            }
            #[cfg(any(feature = "floating", feature = "cascade"))]
            Hook::Place(info) => {
                let placement = self.policy.place(&mut cx, &window(info));
                Decision::Placement(wit::Placement {
                    position: wit::Point {
                        x: placement.position.x,
                        y: placement.position.y,
                    },
                    size: placement.size.map(|s| wit::Size {
                        width: s.w,
                        height: s.h,
                    }),
                })
            }
            #[cfg(any(feature = "floating", feature = "cascade"))]
            Hook::Arrange(_) => Decision::Arrangement(Vec::new()),
            #[cfg(any(feature = "floating", feature = "cascade"))]
            Hook::Request(_) => Decision::Request(wit::RequestReply::Allow),
            #[cfg(feature = "decorator")]
            Hook::Mode((info, pref)) => {
                Decision::Mode(match self.policy.mode(&mut cx, &window(info), pref.map(mode)) {
                    api::DecoMode::ClientSide => wit::DecorationMode::ClientSide,
                    api::DecoMode::ServerSide => wit::DecorationMode::ServerSide,
                })
            }
            #[cfg(feature = "decorator")]
            Hook::Layout(info) => {
                Decision::Layout(drawing::layout(self.policy.layout(&mut cx, &window(info)))?)
            }
            #[cfg(feature = "decorator")]
            Hook::Draw((info, size)) => {
                let mut canvas = api::Canvas::new(api::Size::new(size.width, size.height));
                self.policy.draw(&mut cx, &window(info), &mut canvas);
                Decision::Drawing(
                    canvas
                        .primitives()
                        .iter()
                        .map(drawing::primitive)
                        .collect::<Result<_, _>>()?,
                )
            }
            #[cfg(feature = "keybinds")]
            Hook::Key(key) => Decision::Flow(flow(self.policy.on_key(
                &mut cx,
                &api::KeyEvent {
                    name: key.name,
                    keysym: key.keysym,
                    mods: modifiers(key.mods),
                    pressed: key.pressed,
                },
            ))),
            #[cfg(feature = "keybinds")]
            Hook::Pointer(pointer) => Decision::Flow(flow(self.policy.on_pointer(
                &mut cx,
                &api::PointerEvent {
                    button: pointer.button,
                    pressed: pointer.pressed,
                    mods: modifiers(pointer.mods),
                    position: point(pointer.position),
                    window: pointer.window.map(api::WindowId),
                },
            ))),
            _ => return Err("hook does not belong to this component's role".into()),
        };
        Ok(wit::Response {
            decision,
            commands: commands.into_iter().map(command).collect::<Result<_, _>>()?,
        })
    }
}

fn point(value: wit::Point) -> api::Point {
    api::Point::new(value.x, value.y)
}

fn rect(value: wit::Rect) -> api::Rect {
    api::Rect::new(value.x, value.y, value.width, value.height)
}

fn mode(value: wit::DecorationMode) -> api::DecoMode {
    match value {
        wit::DecorationMode::ClientSide => api::DecoMode::ClientSide,
        wit::DecorationMode::ServerSide => api::DecoMode::ServerSide,
    }
}

fn window(value: wit::Window) -> api::WindowInfo {
    api::WindowInfo {
        id: api::WindowId(value.id),
        app_id: value.app_id,
        title: value.title,
        rect: rect(value.content),
        frame: rect(value.frame),
        focused: value.focused,
        maximized: value.maximized,
        decorations: mode(value.decorations),
    }
}

fn world(value: wit::DesktopState) -> api::World {
    api::World {
        windows: value.windows.into_iter().map(window).collect(),
        outputs: value
            .outputs
            .into_iter()
            .map(|out| api::OutputInfo {
                id: api::OutputId(out.id),
                name: out.name,
                rect: rect(out.rect),
                work_area: rect(out.work_area),
            })
            .collect(),
        focused: value.focused.map(api::WindowId),
        cursor: point(value.cursor),
        settings: api::Settings { nested: value.nested },
    }
}

fn edges(value: api::Edges) -> wit::Edges {
    wit::Edges {
        top: value.top,
        bottom: value.bottom,
        left: value.left,
        right: value.right,
    }
}

#[cfg(feature = "keybinds")]
fn modifiers(value: wit::Modifiers) -> api::Modifiers {
    api::Modifiers {
        ctrl: value.ctrl,
        alt: value.alt,
        shift: value.shift,
        logo: value.logo,
    }
}

#[cfg(feature = "keybinds")]
fn flow(value: api::Flow) -> wit::Flow {
    match value {
        api::Flow::Pass => wit::Flow::Pass,
        api::Flow::Consume => wit::Flow::Consume,
    }
}

fn command(value: api::Command) -> Result<wit::Command, String> {
    use api::Command as C;
    Ok(match value {
        C::Spawn { cmd, env } => wit::Command::Spawn(wit::SpawnArgs { cmd, env }),
        C::SpawnTerminal => wit::Command::SpawnTerminal,
        C::Quit => wit::Command::Quit,
        C::ReloadConfig => wit::Command::ReloadConfig,
        C::Focus(id) => wit::Command::Focus(id.0),
        C::Close(id) => wit::Command::Close(id.0),
        C::Kill(id) => wit::Command::Kill(id.0),
        C::SetState(id, api::WindowStateChange::ToggleMaximize) => {
            wit::Command::SetState((id.0, wit::WindowStateChange::ToggleMaximize))
        }
        C::BeginInteractiveMove(id) => wit::Command::BeginInteractiveMove(id.0),
        C::BeginInteractiveResize(id, value) => wit::Command::BeginInteractiveResize((id.0, edges(value))),
        other => return Err(format!("unsupported bundled plugin command: {other:?}")),
    })
}

#[cfg(feature = "decorator")]
mod drawing;

export!(Component);
