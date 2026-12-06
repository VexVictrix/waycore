//! Translate the built-in decorator's drawing instructions to WIT values.
use super::{api, edges, wit};

fn point(p: api::Point) -> wit::Point {
    wit::Point { x: p.x, y: p.y }
}

fn rect(r: api::Rect) -> wit::Rect {
    wit::Rect {
        x: r.x,
        y: r.y,
        width: r.w,
        height: r.h,
    }
}

fn color(c: api::Color) -> wit::Color {
    wit::Color {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

pub(super) fn layout(value: api::DecoLayout) -> Result<wit::DecorationLayout, String> {
    let api::Insets {
        top,
        right,
        bottom,
        left,
    } = value.insets;
    let regions = value
        .regions
        .into_iter()
        .map(|region| {
            use api::DecoAction as A;
            use wit::DecorationAction as W;
            let action = match region.action {
                A::Move => W::Move,
                A::Resize(value) => W::Resize(edges(value)),
                A::Close => W::Close,
                A::Maximize => W::Maximize,
                A::Minimize => W::Minimize,
                A::Menu => W::Menu,
                A::Custom(id) => W::Custom(id),
                other => return Err(format!("unsupported decoration action: {other:?}")),
            };
            Ok(wit::DecorationRegion {
                rect: rect(region.rect),
                action,
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(wit::DecorationLayout {
        insets: wit::Insets {
            top,
            right,
            bottom,
            left,
        },
        regions,
    })
}

pub(super) fn primitive(value: &api::Primitive) -> Result<wit::Primitive, String> {
    use api::Primitive as P;
    use wit::Primitive as W;
    Ok(match *value {
        P::Rect { rect: r, color: c } => W::Rect((rect(r), color(c))),
        P::RoundedRect {
            rect: r,
            radius,
            color: c,
        } => W::RoundedRect((rect(r), radius, color(c))),
        P::Border {
            rect: r,
            width,
            color: c,
        } => W::Border((rect(r), width, color(c))),
        P::Line {
            from,
            to,
            width,
            color: c,
        } => W::Line((point(from), point(to), width, color(c))),
        P::Circle {
            center,
            radius,
            color: c,
        } => W::Circle((point(center), radius, color(c))),
        P::Text {
            pos,
            ref text,
            size,
            color: c,
            max_width,
        } => W::Text((point(pos), text.clone(), size, color(c), max_width)),
        ref other => return Err(format!("unsupported drawing primitive: {other:?}")),
    })
}
