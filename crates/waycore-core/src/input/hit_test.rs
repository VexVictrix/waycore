//! Find the surface or server-side decoration under a pointer position.

use crate::{Waycore, compositor::windows::window_id};
use smithay::{
    desktop::{LayerSurface, Window, WindowSurfaceType, layer_map_for_output},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
    wayland::shell::wlr_layer::Layer,
};
use waycore_api::DecoAction;

/// What is under a point on screen.
pub enum Under {
    /// A client surface; `origin` is that surface's position in global
    /// coordinates (so `point - origin` is surface-local).
    Surface {
        window: Window,
        surface: WlSurface,
        origin: Point<f64, Logical>,
    },
    /// A server-side decoration. `action` is `None` on frame pixels without
    /// a region: they still block the click from reaching windows below.
    Decoration {
        window: Window,
        action: Option<DecoAction>,
    },
    /// A layer-shell surface (panel, wallpaper, launcher, overlay) or one of
    /// its popups. `origin` as for `Surface`.
    Layer {
        layer: LayerSurface,
        surface: WlSurface,
        origin: Point<f64, Logical>,
    },
}

impl Under {
    /// The window under the point; `None` over a layer surface.
    pub fn window(&self) -> Option<&Window> {
        match self {
            Self::Surface { window, .. } | Self::Decoration { window, .. } => Some(window),
            Self::Layer { .. } => None,
        }
    }
}

impl Waycore {
    ///
    /// Windows are checked top to bottom, each first by its surfaces (popups
    /// included) and then by its frame, so a window's title bar correctly
    /// covers the windows below it.
    pub fn under(&self, point: Point<f64, Logical>) -> Option<Under> {
        // Front to back: overlay and top layers, windows, then bottom and
        // background layers (the same order as rendering).
        if let Some(under) = self.layer_under(point, &[Layer::Overlay, Layer::Top]) {
            return Some(under);
        }
        self.window_under(point)
            .or_else(|| self.layer_under(point, &[Layer::Bottom, Layer::Background]))
    }

    /// The layer surface under `point` among `layers` (in that order). A
    /// surface whose input region excludes the point (a click-through
    /// overlay) is skipped, so the click reaches what's below.
    fn layer_under(&self, point: Point<f64, Logical>, layers: &[Layer]) -> Option<Under> {
        let output = self.space.output_under(point).next()?;
        let output_loc = self.space.output_geometry(output)?.loc;
        let map = layer_map_for_output(output);
        let local = point - output_loc.to_f64();
        for &kind in layers {
            // Later-mapped surfaces of one layer are drawn on top.
            for layer in map.layers_on(kind).rev() {
                let Some(geo) = map.layer_geometry(layer) else {
                    continue;
                };
                if let Some((surface, offset)) =
                    layer.surface_under(local - geo.loc.to_f64(), WindowSurfaceType::ALL)
                {
                    return Some(Under::Layer {
                        layer: layer.clone(),
                        surface,
                        origin: (offset + geo.loc + output_loc).to_f64(),
                    });
                }
            }
        }
        None
    }

    /// The window (or its frame) under `point`.
    fn window_under(&self, point: Point<f64, Logical>) -> Option<Under> {
        for window in self.space.elements().rev() {
            let Some(loc) = self.space.element_location(window) else {
                continue;
            };
            let render_loc = loc - window.geometry().loc;
            if let Some((surface, offset)) =
                window.surface_under(point - render_loc.to_f64(), WindowSurfaceType::ALL)
            {
                return Some(Under::Surface {
                    window: window.clone(),
                    surface,
                    origin: (offset + render_loc).to_f64(),
                });
            }
            let Some(deco) = window_id(window)
                .and_then(|id| self.windows.get(&id))
                .and_then(|m| m.decoration.as_ref())
            else {
                continue;
            };
            let Some(frame) = self.frame_rect(window) else {
                continue;
            };
            let p = waycore_api::Point::new(point.x.floor() as i32, point.y.floor() as i32);
            if frame.contains(p) {
                let local = waycore_api::Point::new(p.x - frame.x, p.y - frame.y);
                return Some(Under::Decoration {
                    window: window.clone(),
                    action: deco.layout.action_at(local),
                });
            }
        }
        None
    }
    /// The client surface under a point (for pointer focus), and its origin
    /// in global coordinates. `None` over decorations and the background.
    pub fn surface_under(&self, point: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        match self.under(point)? {
            Under::Surface { surface, origin, .. } | Under::Layer { surface, origin, .. } => {
                Some((surface, origin))
            }
            Under::Decoration { .. } => None,
        }
    }
}
