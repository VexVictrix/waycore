//! Translate between the versioned component interface and the native API.
use anyhow::{Result, bail, ensure};
use waycore_api as api;

use super::wit;

fn point(value: api::Point) -> wit::Point {
    wit::Point {
        x: value.x,
        y: value.y,
    }
}

pub(super) fn size(value: api::Size) -> wit::Size {
    wit::Size {
        width: value.w,
        height: value.h,
    }
}

fn rect(value: api::Rect) -> wit::Rect {
    wit::Rect {
        x: value.x,
        y: value.y,
        width: value.w,
        height: value.h,
    }
}

pub(super) fn mode(value: api::DecoMode) -> wit::DecorationMode {
    match value {
        api::DecoMode::ClientSide => wit::DecorationMode::ClientSide,
        api::DecoMode::ServerSide => wit::DecorationMode::ServerSide,
    }
}

pub(super) fn native_mode(value: wit::DecorationMode) -> api::DecoMode {
    match value {
        wit::DecorationMode::ClientSide => api::DecoMode::ClientSide,
        wit::DecorationMode::ServerSide => api::DecoMode::ServerSide,
    }
}

pub(super) fn window(value: &api::WindowInfo) -> wit::Window {
    wit::Window {
        id: value.id.0,
        app_id: value.app_id.clone(),
        title: value.title.clone(),
        content: rect(value.rect),
        frame: rect(value.frame),
        focused: value.focused,
        maximized: value.maximized,
        decorations: mode(value.decorations),
    }
}

fn output(value: &api::OutputInfo) -> wit::Output {
    wit::Output {
        id: value.id.0,
        name: value.name.clone(),
        rect: rect(value.rect),
        work_area: rect(value.work_area),
    }
}

pub(super) fn desktop(cx: &api::Context) -> wit::DesktopState {
    wit::DesktopState {
        windows: cx.windows().iter().map(window).collect(),
        outputs: cx.outputs().iter().map(output).collect(),
        focused: cx.focused().map(|id| id.0),
        cursor: point(cx.cursor_position()),
        nested: cx.settings().nested,
    }
}

fn modifiers(value: api::Modifiers) -> wit::Modifiers {
    wit::Modifiers {
        ctrl: value.ctrl,
        alt: value.alt,
        shift: value.shift,
        logo: value.logo,
    }
}

pub(super) fn key(value: &api::KeyEvent) -> wit::KeyEvent {
    wit::KeyEvent {
        name: value.name.clone(),
        keysym: value.keysym,
        mods: modifiers(value.mods),
        pressed: value.pressed,
    }
}

pub(super) fn pointer(value: &api::PointerEvent) -> wit::PointerEvent {
    wit::PointerEvent {
        button: value.button,
        pressed: value.pressed,
        mods: modifiers(value.mods),
        position: point(value.position),
        window: value.window.map(|id| id.0),
    }
}

pub(super) fn event(value: &api::Event) -> Result<wit::Event> {
    use api::Event;
    Ok(match value {
        Event::Startup => wit::Event::Startup,
        Event::ConfigReloaded => wit::Event::ConfigReloaded,
        Event::WindowOpened { window: info } => wit::Event::WindowOpened(window(info)),
        Event::WindowClosed { id } => wit::Event::WindowClosed(id.0),
        Event::WindowTitleChanged { id, title } => wit::Event::WindowTitleChanged((id.0, title.clone())),
        Event::WindowAppIdChanged { id, app_id } => wit::Event::WindowAppIdChanged((id.0, app_id.clone())),
        Event::FocusChanged { old, new } => {
            wit::Event::FocusChanged((old.map(|id| id.0), new.map(|id| id.0)))
        }
        Event::OutputAdded { output: info } => wit::Event::OutputAdded(output(info)),
        Event::OutputRemoved { id } => wit::Event::OutputRemoved(id.0),
        Event::DecorationClicked { id, region } => wit::Event::DecorationClicked((id.0, *region)),
        _ => bail!("unsupported event"),
    })
}

pub(super) fn request(value: &api::WindowRequest) -> Result<wit::WindowRequest> {
    use api::WindowRequest;
    Ok(match value {
        WindowRequest::Move(id) => wit::WindowRequest::Move(id.0),
        WindowRequest::Resize(id) => wit::WindowRequest::Resize(id.0),
        WindowRequest::Maximize(id) => wit::WindowRequest::Maximize(id.0),
        WindowRequest::Unmaximize(id) => wit::WindowRequest::Unmaximize(id.0),
        _ => bail!("unsupported window request"),
    })
}

// Leave headroom for additions, subtraction, scaling and renderer conversions.
fn checked_point(value: wit::Point) -> Result<api::Point> {
    ensure!(
        (-1_000_000..=1_000_000).contains(&value.x) && (-1_000_000..=1_000_000).contains(&value.y),
        "coordinates out of range"
    );
    Ok(api::Point::new(value.x, value.y))
}

fn checked_size(width: i32, height: i32) -> Result<api::Size> {
    ensure!(
        (0..=32_768).contains(&width) && (0..=32_768).contains(&height),
        "dimensions out of range"
    );
    Ok(api::Size::new(width, height))
}

pub(super) fn checked_rect(value: wit::Rect) -> Result<api::Rect> {
    let origin = checked_point(wit::Point {
        x: value.x,
        y: value.y,
    })?;
    let dimensions = checked_size(value.width, value.height)?;
    Ok(api::Rect::new(origin.x, origin.y, dimensions.w, dimensions.h))
}

pub(super) fn placement(value: wit::Placement) -> Result<api::Placement> {
    Ok(api::Placement {
        position: checked_point(value.position)?,
        size: value
            .size
            .map(|size| checked_size(size.width, size.height))
            .transpose()?,
    })
}

fn edges(value: wit::Edges) -> api::Edges {
    api::Edges::new(value.top, value.bottom, value.left, value.right)
}

pub(super) fn layout(value: wit::DecorationLayout) -> Result<api::DecoLayout> {
    let wit::Insets {
        top,
        right,
        bottom,
        left,
    } = value.insets;
    ensure!(
        [top, right, bottom, left]
            .into_iter()
            .all(|n| (0..=256).contains(&n)),
        "decoration insets out of range"
    );
    ensure!(value.regions.len() <= 4096, "too many hit regions");
    let regions = value
        .regions
        .into_iter()
        .map(|region| {
            use wit::DecorationAction as Action;
            let action = match region.action {
                Action::Move => api::DecoAction::Move,
                Action::Resize(value) => api::DecoAction::Resize(edges(value)),
                Action::Close => api::DecoAction::Close,
                Action::Maximize => api::DecoAction::Maximize,
                Action::Minimize => api::DecoAction::Minimize,
                Action::Menu => api::DecoAction::Menu,
                Action::Custom(id) => api::DecoAction::Custom(id),
            };
            Ok(api::DecoRegion {
                rect: checked_rect(region.rect)?,
                action,
            })
        })
        .collect::<Result<_>>()?;
    Ok(api::DecoLayout {
        insets: api::Insets {
            top,
            right,
            bottom,
            left,
        },
        regions,
    })
}

fn color(value: wit::Color) -> api::Color {
    api::Color::rgba(value.r, value.g, value.b, value.a)
}

fn drawing_size(value: f32) -> Result<f32> {
    ensure!((0.0..=32_768.0).contains(&value), "drawing size out of range");
    Ok(value)
}

pub(super) fn primitive(value: wit::Primitive) -> Result<api::Primitive> {
    use wit::Primitive as P;
    Ok(match value {
        P::Rect((rect, ink)) => api::Primitive::Rect {
            rect: checked_rect(rect)?,
            color: color(ink),
        },
        P::RoundedRect((rect, radius, ink)) => api::Primitive::RoundedRect {
            rect: checked_rect(rect)?,
            radius: drawing_size(radius)?,
            color: color(ink),
        },
        P::Border((rect, width, ink)) => api::Primitive::Border {
            rect: checked_rect(rect)?,
            width: checked_size(width, 0)?.w,
            color: color(ink),
        },
        P::Line((from, to, width, ink)) => api::Primitive::Line {
            from: checked_point(from)?,
            to: checked_point(to)?,
            width: drawing_size(width)?,
            color: color(ink),
        },
        P::Circle((center, radius, ink)) => api::Primitive::Circle {
            center: checked_point(center)?,
            radius: drawing_size(radius)?,
            color: color(ink),
        },
        P::Text((pos, text, size, ink, max_width)) => {
            ensure!(
                text.len() <= 4096 && (1.0..=256.0).contains(&size),
                "decoration text out of range"
            );
            api::Primitive::Text {
                pos: checked_point(pos)?,
                text,
                size,
                color: color(ink),
                max_width: checked_size(max_width, 0)?.w,
            }
        }
    })
}

pub(super) fn command(value: wit::Command) -> Result<api::Command> {
    use wit::Command as C;
    Ok(match value {
        C::Spawn(args) => api::Command::Spawn {
            cmd: args.cmd,
            env: args.env,
        },
        C::SpawnTerminal => api::Command::SpawnTerminal,
        C::SpawnInTerminal(cmd) => api::Command::SpawnInTerminal { cmd },
        C::Quit => api::Command::Quit,
        C::ReloadConfig => api::Command::ReloadConfig,
        C::Focus(id) => api::Command::Focus(api::WindowId(id)),
        C::Close(id) => api::Command::Close(api::WindowId(id)),
        C::Kill(id) => api::Command::Kill(api::WindowId(id)),
        C::SetGeometry((id, rect)) => api::Command::SetGeometry(api::WindowId(id), checked_rect(rect)?),
        C::Move((id, point)) => api::Command::Move(api::WindowId(id), checked_point(point)?),
        C::Raise(id) => api::Command::Raise(api::WindowId(id)),
        C::SetState((id, state)) => api::Command::SetState(
            api::WindowId(id),
            match state {
                wit::WindowStateChange::Minimize => api::WindowStateChange::Minimize,
                wit::WindowStateChange::Unminimize => api::WindowStateChange::Unminimize,
                wit::WindowStateChange::Maximize => api::WindowStateChange::Maximize,
                wit::WindowStateChange::Unmaximize => api::WindowStateChange::Unmaximize,
                wit::WindowStateChange::ToggleMaximize => api::WindowStateChange::ToggleMaximize,
            },
        ),
        C::BeginInteractiveMove(id) => api::Command::BeginInteractiveMove(api::WindowId(id)),
        C::BeginInteractiveResize((id, value)) => {
            api::Command::BeginInteractiveResize(api::WindowId(id), edges(value))
        }
        C::SetOutputConfig((id, config)) => {
            ensure!(
                config.scale.is_none_or(|n| (0.25..=8.0).contains(&n)),
                "output scale out of range"
            );
            if let Some((width, height, refresh)) = config.mode {
                checked_size(width, height)?;
                ensure!(
                    width > 0 && height > 0 && refresh.is_none_or(|n| n.is_finite() && n > 0.0),
                    "invalid output mode"
                );
            }
            api::Command::SetOutputConfig(
                api::OutputId(id),
                api::OutputConfig {
                    mode: config.mode,
                    position: config.position.map(checked_point).transpose()?,
                    scale: config.scale,
                    transform: config.transform,
                },
            )
        }
    })
}
