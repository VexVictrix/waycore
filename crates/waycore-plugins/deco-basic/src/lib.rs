//! Basic server-side decorations (DESIGN.md section 7): a title bar with the
//! window title, close and maximize buttons, and a 1 px border.
//!
//! Around the visible border is a thin invisible margin, so the window can be
//! resized without hunting for a 1 px line. There's no minimize button yet:
//! nothing could bring a minimized window back until a taskbar exists (M6).
//!
//! Config (`[plugin.deco-basic]`), all optional:
//!
//! ```toml
//! [plugin.deco-basic]
//! title_height = 28
//! font_size = 13.0
//! active_title = "#3b2a5cff"
//! inactive_title = "#2a2236ff"
//! active_text = "#ffffffff"
//! inactive_text = "#a89cb8ff"
//! border = "#120c1cff"
//! force = false   # true: ask every app for server-side decorations
//! ```
//!
//! Built-in plugins use only the public `waycore-api`, never Smithay.

use serde::Deserialize;
use waycore_api::{
    Canvas, Color, Context, DecoAction, DecoLayout, DecoMode, DecoRegion, Decorator, Edges, Insets, Plugin,
    PluginError, Point, Primitive, Rect, Size, WindowInfo,
};

/// Width of the invisible resize margin outside the border.
const MARGIN: i32 = 4;
/// Width of the visible border.
const BORDER: i32 = 1;
/// Corner resize squares are this big, so corners are easy to grab.
const CORNER: i32 = 16;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub title_height: i32,
    pub font_size: f32,
    pub active_title: String,
    pub inactive_title: String,
    pub active_text: String,
    pub inactive_text: String,
    pub border: String,
    pub force: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            title_height: 28,
            font_size: 13.0,
            active_title: "#3b2a5cff".into(),
            inactive_title: "#2a2236ff".into(),
            active_text: "#ffffffff".into(),
            inactive_text: "#a89cb8ff".into(),
            border: "#120c1cff".into(),
            force: false,
        }
    }
}

/// The parsed theme.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Theme {
    title_height: i32,
    font_size: f32,
    active_title: Color,
    inactive_title: Color,
    active_text: Color,
    inactive_text: Color,
    border: Color,
    force: bool,
}

impl TryFrom<Config> for Theme {
    type Error = String;

    fn try_from(c: Config) -> Result<Self, String> {
        let color =
            |name: &str, s: &str| Color::from_hex(s).ok_or(format!("{name}: {s:?} is not #rrggbb[aa]"));
        Ok(Self {
            title_height: c.title_height.clamp(12, 200),
            font_size: c.font_size.clamp(6.0, 72.0),
            active_title: color("active_title", &c.active_title)?,
            inactive_title: color("inactive_title", &c.inactive_title)?,
            active_text: color("active_text", &c.active_text)?,
            inactive_text: color("inactive_text", &c.inactive_text)?,
            border: color("border", &c.border)?,
            force: c.force,
        })
    }
}

impl Default for Theme {
    fn default() -> Self {
        Config::default().try_into().expect("the default theme is valid")
    }
}

#[derive(Default)]
pub struct DecoBasic {
    theme: Theme,
}

impl Plugin for DecoBasic {
    fn init(&mut self, cx: &mut Context) -> Result<(), PluginError> {
        let config = cx.config::<Config>().map_err(|e| PluginError(e.to_string()))?;
        self.theme = config.try_into().map_err(PluginError)?;
        Ok(())
    }
}

/// The pieces of the frame, in frame coordinates.
struct Parts {
    /// Outside edge of the visible border.
    outline: Rect,
    title: Rect,
    close: Rect,
    maximize: Rect,
    minimize: Rect,
}

impl DecoBasic {
    /// Margin plus border; zero when maximized (nothing to resize, no border
    /// needed against the screen edge).
    fn edge(win: &WindowInfo) -> (i32, i32) {
        if win.maximized { (0, 0) } else { (MARGIN, BORDER) }
    }

    fn insets(&self, win: &WindowInfo) -> Insets {
        let (m, b) = Self::edge(win);
        Insets {
            top: m + b + self.theme.title_height,
            right: m + b,
            bottom: m + b,
            left: m + b,
        }
    }

    fn parts(&self, win: &WindowInfo, size: Size) -> Parts {
        let (m, b) = Self::edge(win);
        let t = self.theme.title_height;
        let inner = m + b;
        let title = Rect::new(inner, inner, size.w - 2 * inner, t);
        let close = Rect::new(title.x + title.w - t, title.y, t, t);
        let maximize = Rect::new(close.x - t, title.y, t, t);
        let minimize = Rect::new(maximize.x - t, title.y, t, t);
        Parts {
            minimize,
            outline: Rect::new(m, m, size.w - 2 * m, size.h - 2 * m),
            title,
            close,
            maximize,
        }
    }

    fn frame_size(&self, win: &WindowInfo) -> Size {
        self.insets(win).grow(win.rect).size()
    }
}

impl Decorator for DecoBasic {
    fn mode(&mut self, _cx: &mut Context, _win: &WindowInfo, client_pref: Option<DecoMode>) -> DecoMode {
        if self.theme.force {
            return DecoMode::ServerSide;
        }
        // An app that talks xdg-decoration at all but has no preference gets
        // our frame; an app that asks for its own keeps it.
        client_pref.unwrap_or(DecoMode::ServerSide)
    }

    fn layout(&mut self, _cx: &mut Context, win: &WindowInfo) -> DecoLayout {
        let size = self.frame_size(win);
        let p = self.parts(win, size);
        let mut regions = vec![
            DecoRegion {
                rect: p.minimize,
                action: DecoAction::Minimize,
            },
            DecoRegion {
                rect: p.close,
                action: DecoAction::Close,
            },
            DecoRegion {
                rect: p.maximize,
                action: DecoAction::Maximize,
            },
        ];
        if !win.maximized {
            let (w, h) = (size.w, size.h);
            let e = MARGIN + BORDER;
            let resize = |rect, edges| DecoRegion {
                rect,
                action: DecoAction::Resize(edges),
            };
            regions.extend([
                resize(Rect::new(0, 0, CORNER, CORNER), Edges::TOP_LEFT),
                resize(Rect::new(w - CORNER, 0, CORNER, CORNER), Edges::TOP_RIGHT),
                resize(Rect::new(0, h - CORNER, CORNER, CORNER), Edges::BOTTOM_LEFT),
                resize(
                    Rect::new(w - CORNER, h - CORNER, CORNER, CORNER),
                    Edges::BOTTOM_RIGHT,
                ),
                resize(Rect::new(0, 0, w, e), Edges::TOP),
                resize(Rect::new(0, h - e, w, e), Edges::BOTTOM),
                resize(Rect::new(0, 0, e, h), Edges::LEFT),
                resize(Rect::new(w - e, 0, e, h), Edges::RIGHT),
            ]);
        }
        regions.push(DecoRegion {
            rect: p.title,
            action: DecoAction::Move,
        });
        DecoLayout {
            insets: self.insets(win),
            regions,
        }
    }

    fn draw(&mut self, _cx: &mut Context, win: &WindowInfo, canvas: &mut Canvas) {
        let theme = self.theme;
        let p = self.parts(win, canvas.size());
        let (bg, fg) = if win.focused {
            (theme.active_title, theme.active_text)
        } else {
            (theme.inactive_title, theme.inactive_text)
        };

        if !win.maximized {
            canvas.push(Primitive::Border {
                rect: p.outline,
                width: BORDER,
                color: theme.border,
            });
        }
        canvas.push(Primitive::Rect {
            rect: p.title,
            color: bg,
        });

        let line_h = theme.font_size * 1.2;
        let pad = 10;
        canvas.push(Primitive::Text {
            pos: Point::new(
                p.title.x + pad,
                p.title.y + ((p.title.h as f32 - line_h) / 2.0).round() as i32,
            ),
            text: win.title.clone(),
            size: theme.font_size,
            color: fg,
            max_width: (p.minimize.x - p.title.x - 2 * pad).max(0),
        });

        let center = Point::new(p.minimize.x + p.minimize.w / 2, p.minimize.y + p.minimize.h / 2);
        let half = (theme.title_height as f32 * 0.18).round() as i32;
        canvas.push(Primitive::Line {
            from: Point::new(center.x - half, center.y),
            to: Point::new(center.x + half, center.y),
            width: 1.5,
            color: fg,
        });

        // Close: a "×" in the middle of its square.
        let g = (theme.title_height as f32 * 0.18).round() as i32;
        let c = Point::new(p.close.x + p.close.w / 2, p.close.y + p.close.h / 2);
        for (from, to) in [
            (Point::new(c.x - g, c.y - g), Point::new(c.x + g, c.y + g)),
            (Point::new(c.x - g, c.y + g), Point::new(c.x + g, c.y - g)),
        ] {
            canvas.push(Primitive::Line {
                from,
                to,
                width: 1.5,
                color: fg,
            });
        }
        // Maximize: a square outline (two overlapping ones when maximized).
        let m = Point::new(p.maximize.x + p.maximize.w / 2, p.maximize.y + p.maximize.h / 2);
        let square = |dx: i32, dy: i32| Primitive::Border {
            rect: Rect::new(m.x - g + dx, m.y - g + dy, 2 * g, 2 * g),
            width: 1,
            color: fg,
        };
        if win.maximized {
            canvas.push(square(2, -2));
            canvas.push(Primitive::Rect {
                rect: Rect::new(m.x - g - 2, m.y - g + 2, 2 * g, 2 * g),
                color: bg,
            });
            canvas.push(square(-2, 2));
        } else {
            canvas.push(square(0, 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use waycore_api::{PluginConfig, WindowId, World};

    use super::*;

    fn win(maximized: bool) -> WindowInfo {
        WindowInfo {
            id: WindowId(1),
            app_id: "foot".into(),
            title: "hello".into(),
            rect: Rect::new(100, 100, 400, 300),
            frame: Rect::new(100, 100, 400, 300),
            focused: true,
            maximized,
            decorations: DecoMode::ServerSide,
        }
    }

    fn with_cx<R>(f: impl FnOnce(&mut Context) -> R) -> R {
        let world = World::default();
        let config = PluginConfig::default();
        f(&mut Context::new(&world, &config, &mut vec![]))
    }

    #[test]
    fn layout_hit_regions() {
        let mut d = DecoBasic::default();
        let layout = with_cx(|cx| d.layout(cx, &win(false)));
        assert_eq!(
            layout.insets,
            Insets {
                top: 33,
                right: 5,
                bottom: 5,
                left: 5
            }
        );
        // Frame is 410 x 338. The close button is the rightmost title square.
        assert_eq!(
            layout.action_at(Point::new(410 - 5 - 14, 5 + 14)),
            Some(DecoAction::Close)
        );
        assert_eq!(
            layout.action_at(Point::new(410 - 5 - 28 - 14, 19)),
            Some(DecoAction::Maximize)
        );
        assert_eq!(
            layout.action_at(Point::new(410 - 5 - 56 - 14, 19)),
            Some(DecoAction::Minimize)
        );
        assert_eq!(layout.action_at(Point::new(100, 19)), Some(DecoAction::Move));
        assert_eq!(
            layout.action_at(Point::new(1, 1)),
            Some(DecoAction::Resize(Edges::TOP_LEFT))
        );
        assert_eq!(
            layout.action_at(Point::new(200, 336)),
            Some(DecoAction::Resize(Edges::BOTTOM))
        );
    }

    #[test]
    fn maximized_has_only_a_title_bar() {
        let mut d = DecoBasic::default();
        let layout = with_cx(|cx| d.layout(cx, &win(true)));
        assert_eq!(
            layout.insets,
            Insets {
                top: 28,
                ..Insets::ZERO
            }
        );
        assert!(
            !layout
                .regions
                .iter()
                .any(|r| matches!(r.action, DecoAction::Resize(_)))
        );
    }

    #[test]
    fn honours_client_preference_unless_forced() {
        let mut d = DecoBasic::default();
        let w = win(false);
        assert_eq!(
            with_cx(|cx| d.mode(cx, &w, Some(DecoMode::ClientSide))),
            DecoMode::ClientSide
        );
        assert_eq!(with_cx(|cx| d.mode(cx, &w, None)), DecoMode::ServerSide);
        d.theme.force = true;
        assert_eq!(
            with_cx(|cx| d.mode(cx, &w, Some(DecoMode::ClientSide))),
            DecoMode::ServerSide
        );
    }

    #[test]
    fn bad_colour_fails_init() {
        let mut d = DecoBasic::default();
        let table: toml::Table = toml::from_str(r#"border = "purple""#).unwrap();
        let world = World::default();
        let config = PluginConfig::new(table);
        assert!(d.init(&mut Context::new(&world, &config, &mut vec![])).is_err());
    }

    #[test]
    fn draw_emits_title_text() {
        let mut d = DecoBasic::default();
        let w = win(false);
        let mut canvas = Canvas::new(d.frame_size(&w));
        with_cx(|cx| d.draw(cx, &w, &mut canvas));
        assert!(
            canvas
                .primitives()
                .iter()
                .any(|p| matches!(p, Primitive::Text { text, .. } if text == "hello"))
        );
    }
}
