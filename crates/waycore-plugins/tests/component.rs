use std::collections::BTreeMap;

use waycore_api::{
    Canvas, Command, DecoMode, Event, Flow, KeyEvent, Modifiers, OutputId, Point, PointerEvent, Rect,
    RequestReply, Size, WindowId, WindowInfo, WindowRequest, World,
};
use waycore_plugins::{PluginHost, Selection};

#[test]
#[ignore = "requires the separately compiled full WIT fixture"]
fn full_component_api() {
    let path = std::env::var("WAYCORE_TEST_COMPONENT").expect("set WAYCORE_TEST_COMPONENT to the fixture");
    let name = format!("wasm:{path}");
    let selected = Selection {
        wm: name.clone(),
        decorator: Some(name.clone()),
        input_filters: vec![name.clone()],
        observers: vec![name.clone()],
    };
    let configs = BTreeMap::from([(name, "fixture = true".parse().unwrap())]);
    let mut host = PluginHost::load(&[], &selected, &configs);
    let window = WindowInfo {
        id: WindowId(3),
        app_id: "org.waycore.fixture".into(),
        title: "fixture".into(),
        rect: Rect::new(0, 12, 640, 480),
        frame: Rect::new(0, 12, 640, 480),
        focused: true,
        maximized: false,
        decorations: DecoMode::ClientSide,
    };
    let world = World {
        windows: vec![window.clone()],
        focused: Some(window.id),
        ..World::default()
    };
    let mut commands = Vec::new();
    host.init(&world, &mut commands);
    assert_eq!(host.names().len(), 4);

    host.queue_event(Event::WindowOpened {
        window: window.clone(),
    });
    host.dispatch_events(&world, &mut commands);
    assert_eq!(commands, vec![Command::Focus(window.id); 4]);
    commands.clear();

    assert_eq!(
        host.place(&world, &mut commands, &window).unwrap().position,
        Point::new(42, 12)
    );
    assert_eq!(
        host.arrange(&world, &mut commands, OutputId(7)),
        vec![(window.id, Rect::new(7, 0, 640, 480))]
    );
    assert_eq!(
        host.on_request(&world, &mut commands, &WindowRequest::Move(window.id)),
        RequestReply::Deny
    );
    assert_eq!(
        host.deco_mode(&world, &mut commands, &window, None),
        DecoMode::ServerSide
    );
    assert_eq!(
        host.deco_layout(&world, &mut commands, &window)
            .unwrap()
            .insets
            .top,
        20
    );
    let mut canvas = Canvas::new(Size::new(640, 500));
    assert!(host.deco_draw(&world, &mut commands, &window, &mut canvas));
    assert_eq!(canvas.primitives().len(), 1);

    let pointer = PointerEvent {
        button: PointerEvent::BTN_LEFT,
        pressed: true,
        mods: Modifiers::default(),
        position: Point::new(1, 2),
        window: Some(window.id),
    };
    assert_eq!(host.on_pointer(&world, &mut commands, &pointer), Flow::Pass);
    let mut key = KeyEvent {
        name: "t".into(),
        keysym: 116,
        mods: Modifiers::default(),
        pressed: true,
    };
    assert_eq!(host.on_key(&world, &mut commands, &key), Flow::Consume);
    assert_eq!(commands, vec![Command::SpawnTerminal]);
    commands.clear();

    key.name = "bad".into();
    assert_eq!(host.on_key(&world, &mut commands, &key), Flow::Pass);
    assert!(commands.is_empty(), "invalid decisions must discard commands");
    assert_eq!(host.names().len(), 3);
    host.shutdown(&world, &mut commands);
}

#[test]
#[ignore = "requires resources/build-plugins.sh"]
fn bundled_components() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/plugins");
    let selected = Selection {
        wm: "floating".into(),
        decorator: Some("deco-basic".into()),
        input_filters: vec!["keybinds".into()],
        observers: Vec::new(),
    };
    let mut host = PluginHost::load(std::slice::from_ref(&directory), &selected, &BTreeMap::new());
    let window = WindowInfo {
        id: WindowId(1),
        app_id: "org.waycore.fixture".into(),
        title: "Fixture".into(),
        rect: Rect::new(0, 0, 400, 300),
        frame: Rect::new(0, 0, 400, 300),
        focused: true,
        maximized: false,
        decorations: DecoMode::ServerSide,
    };
    let mut world = World {
        focused: Some(window.id),
        ..World::default()
    };
    world.settings.nested = true;
    let mut commands = Vec::new();
    host.init(&world, &mut commands);
    host.dispatch_events(&world, &mut commands);
    assert_eq!(host.names(), ["floating", "deco-basic", "keybinds"]);
    assert_eq!(
        host.place(&world, &mut commands, &window).unwrap().position,
        Point::new(440, 210)
    );
    assert_eq!(
        host.deco_mode(&world, &mut commands, &window, Some(DecoMode::ServerSide)),
        DecoMode::ServerSide
    );
    assert!(
        host.deco_layout(&world, &mut commands, &window)
            .unwrap()
            .insets
            .top
            > 0
    );
    let mut canvas = Canvas::new(window.frame.size());
    assert!(host.deco_draw(&world, &mut commands, &window, &mut canvas));
    assert!(!canvas.primitives().is_empty());
    let key = KeyEvent {
        name: "Return".into(),
        keysym: 0xff0d,
        mods: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
        pressed: true,
    };
    assert_eq!(host.on_key(&world, &mut commands, &key), Flow::Consume);
    assert_eq!(commands, [Command::SpawnTerminal]);
    host.shutdown(&world, &mut commands);

    // Swap to another component using the same path as a config reload.
    let mut cascade = PluginHost::load(
        &[directory],
        &Selection {
            wm: "cascade".into(),
            ..selected
        },
        &BTreeMap::new(),
    );
    cascade.init(&world, &mut commands);
    assert_eq!(
        cascade.place(&world, &mut commands, &window).unwrap().position,
        Point::new(40, 40)
    );
    assert_eq!(
        cascade.place(&world, &mut commands, &window).unwrap().position,
        Point::new(80, 80)
    );
}
