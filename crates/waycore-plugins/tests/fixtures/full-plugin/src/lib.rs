wit_bindgen::generate!({
    path: "../../../../../wit",
    world: "plugin",
});

use waycore::plugin::types::*;

struct Fixture;

impl Guest for Fixture {
    fn handle(state: DesktopState, input: Hook) -> Result<Response, String> {
        let mut commands = Vec::new();
        let decision = match input {
            Hook::Init((_, config)) => {
                assert!(config.contains("fixture = true"), "{config}");
                Decision::Unit
            }
            Hook::Event(Event::WindowOpened(window)) => {
                assert_eq!(window.title, "fixture");
                assert_eq!(state.windows[0].id, window.id);
                commands.push(Command::Focus(window.id));
                Decision::Unit
            }
            Hook::Event(_) | Hook::Shutdown => Decision::Unit,
            Hook::Place(window) => Decision::Placement(Placement {
                position: Point {
                    x: 42,
                    y: window.content.y,
                },
                size: None,
            }),
            Hook::Arrange(output) => Decision::Arrangement(vec![(
                state.windows[0].id,
                Rect {
                    x: output as i32,
                    y: 0,
                    width: 640,
                    height: 480,
                },
            )]),
            Hook::Request(_) => Decision::Request(RequestReply::Deny),
            Hook::Mode(_) => Decision::Mode(DecorationMode::ServerSide),
            Hook::Layout(_) => Decision::Layout(DecorationLayout {
                insets: Insets {
                    top: 20,
                    right: 0,
                    bottom: 0,
                    left: 0,
                },
                regions: Vec::new(),
            }),
            Hook::Draw((_, size)) => Decision::Drawing(vec![Primitive::Rect((
                Rect {
                    x: 0,
                    y: 0,
                    width: size.width,
                    height: 20,
                },
                Color {
                    r: 100,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            ))]),
            Hook::Key(key) if key.name == "bad" => {
                commands.push(Command::Quit);
                Decision::Unit
            }
            Hook::Key(_) => {
                commands.push(Command::SpawnTerminal);
                Decision::Flow(Flow::Consume)
            }
            Hook::Pointer(_) => Decision::Flow(Flow::Pass),
        };
        Ok(Response { decision, commands })
    }
}

export!(Fixture);
