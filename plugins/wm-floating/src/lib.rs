//! Floating window managers: windows go where they're put and stay there.
//!
//! - [`Floating`] (`wm = "floating"`, the default) centres new windows on the
//!   output under the cursor, nudging them so they don't land exactly on top
//!   of another window.
//! - [`Cascade`] (`wm = "cascade"`) is a toy: it stacks new windows
//!   diagonally from the output's top-left corner. It exists to show that
//!   placement is pure policy, swappable in `config.toml`.
//!
//! Built-in plugins use only the public `waycore-plugin-api`, never Smithay.

use waycore_plugin_api::{
    API_VERSION, Context, Placement, Plugin, PluginInfo, Point, Rect, WindowInfo, WindowManager,
};

fn info(name: &'static str) -> PluginInfo {
    PluginInfo {
        name,
        version: env!("CARGO_PKG_VERSION"),
        api_version: API_VERSION,
    }
}

/// The usable area: the active output's work area (the screen minus
/// panels), or a fallback when there is no output.
fn area(cx: &Context) -> Rect {
    cx.active_output()
        .map(|o| o.work_area)
        .unwrap_or(Rect::new(0, 0, 1280, 720))
}

/// The default floating window manager.
#[derive(Default)]
pub struct Floating;

impl Plugin for Floating {
    fn info(&self) -> PluginInfo {
        info("floating")
    }
}

/// Offset between windows that would otherwise overlap exactly.
const NUDGE: i32 = 32;

/// Centre `frame` in `area`, then step down-right while another window's
/// frame already starts at that point. Keeps the window inside `area` when it
/// fits.
pub fn centered(area: Rect, frame: Rect, others: &[Rect]) -> Point {
    let mut p = area.center_of(frame.size());
    for _ in 0..others.len() {
        if !others.iter().any(|o| o.loc() == p) {
            break;
        }
        p.x += NUDGE;
        p.y += NUDGE;
    }
    // Never above or left of the area (a title bar off-screen can't be grabbed).
    p.x = p.x.min(area.x + area.w - frame.w).max(area.x);
    p.y = p.y.min(area.y + area.h - frame.h).max(area.y);
    p
}

impl WindowManager for Floating {
    fn place(&mut self, cx: &mut Context, win: &WindowInfo) -> Placement {
        let others: Vec<Rect> = cx
            .windows()
            .iter()
            .filter(|w| w.id != win.id)
            .map(|w| w.frame)
            .collect();
        Placement {
            position: centered(area(cx), win.frame, &others),
            size: None,
        }
    }
}

/// The toy cascading window manager.
#[derive(Default)]
pub struct Cascade {
    next: i32,
}

impl Plugin for Cascade {
    fn info(&self) -> PluginInfo {
        info("cascade")
    }
}

impl WindowManager for Cascade {
    fn place(&mut self, cx: &mut Context, _win: &WindowInfo) -> Placement {
        let area = area(cx);
        let step = 40 * (self.next % 10);
        self.next += 1;
        Placement {
            position: Point::new(area.x + 40 + step, area.y + 40 + step),
            size: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1000, 800);

    #[test]
    fn first_window_is_centered() {
        assert_eq!(
            centered(AREA, Rect::new(0, 0, 400, 300), &[]),
            Point::new(300, 250)
        );
    }

    #[test]
    fn second_window_is_nudged() {
        let first = Rect::new(300, 250, 400, 300);
        assert_eq!(
            centered(AREA, Rect::new(0, 0, 400, 300), &[first]),
            Point::new(332, 282)
        );
    }

    #[test]
    fn huge_window_stays_on_screen_top_left() {
        assert_eq!(centered(AREA, Rect::new(0, 0, 2000, 2000), &[]), Point::new(0, 0));
    }
}
