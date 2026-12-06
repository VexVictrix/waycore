//! `zwlr_layer_shell_v1`: panels, wallpapers, launchers and overlays.
//!
//! A *layer surface* is a surface that belongs to a monitor rather than
//! being a window. The client says which edges to anchor it to (a bar
//! anchored to top, left and right spans the top of the screen), how big it
//! is, and which of four layers it lives on. Waycore stacks them like this,
//! back to front:
//!
//! `background` → `bottom` → windows → `top` → `overlay`
//!
//! (When fullscreen windows arrive, they go between `top` and `overlay`, so
//! an overlay stays visible over a fullscreen game; DESIGN.md section 9,
//! "Overlays".)
//!
//! **Exclusive zone.** A panel can reserve a strip of the screen (its
//! *exclusive zone*). What's left is the output's *work area*: maximized
//! windows fill it, and WM plugins see it as `OutputInfo::work_area`.
//! Smithay's [`LayerMap`](smithay::desktop::LayerMap), one per output, works
//! out every layer surface's position and the work area (`arrange`).
//!
//! **Keyboard.** A layer surface asks for keyboard input in one of three
//! ways: `none` (a wallpaper), `on_demand` (focused when clicked, like a
//! window) or `exclusive` (a launcher: on the top or overlay layer it gets
//! every key until it closes). When it closes, focus goes back to the top
//! window.

use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::{LayerSurface, WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{IsAlive, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
                WlrLayerShellHandler, WlrLayerShellState,
            },
            xdg::PopupSurface,
        },
    },
};
use waycore_api::Rect;

use crate::{Waycore, compositor::windows::window_id, input::focus::KeyboardFocusTarget};

impl WlrLayerShellHandler for Waycore {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    /// A client made a layer surface. It goes on the output it asked for,
    /// or the one under the pointer.
    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        let output = wl_output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.active_output());
        let Some(output) = output else {
            tracing::warn!(%namespace, "layer surface but no monitor to put it on; closing it");
            surface.send_close();
            return;
        };
        tracing::info!(%namespace, ?layer, output = output.name(), "layer surface created");
        if let Err(err) = layer_map_for_output(&output).map_layer(&LayerSurface::new(surface, namespace)) {
            tracing::warn!(%err, "couldn't map the layer surface");
        }
    }

    /// A layer surface opened a popup (a panel's menu). The popup itself
    /// was already tracked when the client created it; now that its parent
    /// is known it can be kept on screen.
    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let found = self.space.outputs().find_map(|o| {
            let map = layer_map_for_output(o);
            map.layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned()
                .map(|l| (o.clone(), l))
        });
        if let Some((output, layer)) = found {
            tracing::info!(namespace = layer.namespace(), "layer surface closed");
            layer_map_for_output(&output).unmap_layer(&layer);
        }
        self.layers_changed();
        self.queue_redraw();
    }
}

/// Whether a surface has a buffer (is visible).
fn is_mapped(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false)
}

impl Waycore {
    /// The output under the pointer, else the first one.
    pub fn active_output(&self) -> Option<Output> {
        let pointer = self.seat.get_pointer().map(|p| p.current_location());
        pointer
            .and_then(|p| self.space.output_under(p).next())
            .or_else(|| self.space.outputs().next())
            .cloned()
    }

    /// The layer surface whose main surface is `surface`, and its output.
    pub fn layer_for_surface(&self, surface: &WlSurface) -> Option<(Output, LayerSurface)> {
        self.space.outputs().find_map(|o| {
            layer_map_for_output(o)
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()
                .map(|l| (o.clone(), l))
        })
    }

    /// The layer-shell part of a commit. Like a window, a new layer surface
    /// first commits without a buffer and waits for its initial `configure`
    /// (its size). Laying the output out first lets that size account for
    /// the other panels.
    pub fn handle_layer_commit(&mut self, surface: &WlSurface) {
        let Some((output, _)) = self.layer_for_surface(surface) else {
            return;
        };
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .and_then(|d| d.lock().ok())
                .is_none_or(|d| d.initial_configure_sent)
        });
        {
            let mut map = layer_map_for_output(&output);
            map.arrange();
            if !initial_configure_sent
                && let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            {
                layer.layer_surface().send_configure();
            }
        }
        self.layers_changed();
    }

    /// Lays out every output's layer surfaces again (after a layer surface
    /// changed, or an output's size or scale did), and when a work area
    /// changed, refits maximized windows and asks the WM to rearrange.
    pub fn layers_changed(&mut self) {
        let mut changed = false;
        for output in self.space.outputs().cloned().collect::<Vec<_>>() {
            layer_map_for_output(&output).arrange();
            let area = self.work_area(&output);
            if self.work_areas.insert(output.name(), area) != Some(area) {
                tracing::debug!(output = output.name(), ?area, "work area changed");
                changed = true;
            }
        }
        if changed {
            self.refit_maximized();
            self.rearrange();
        }
    }

    /// What's left of `output` after panels' exclusive zones, in global
    /// coordinates.
    pub fn work_area(&self, output: &Output) -> Rect {
        let Some(geo) = self.space.output_geometry(output) else {
            return Rect::default();
        };
        let zone = layer_map_for_output(output).non_exclusive_zone();
        Rect::new(
            geo.loc.x + zone.loc.x,
            geo.loc.y + zone.loc.y,
            zone.size.w,
            zone.size.h,
        )
    }

    /// Closes the layer surfaces of an output that is going away. The
    /// clients are told (`closed`) and may recreate them elsewhere.
    pub fn close_layers_on(&mut self, output: &Output) {
        {
            let mut map = layer_map_for_output(output);
            for layer in map.layers().cloned().collect::<Vec<_>>() {
                layer.layer_surface().send_close();
                map.unmap_layer(&layer);
            }
        }
        self.work_areas.remove(&output.name());
    }

    /// The top or overlay layer surface that takes every key right now
    /// (`keyboard_interactivity = exclusive`), if any.
    pub fn exclusive_layer(&self) -> Option<LayerSurface> {
        self.space.outputs().find_map(|output| {
            let map = layer_map_for_output(output);
            [Layer::Overlay, Layer::Top].into_iter().find_map(|kind| {
                map.layers_on(kind)
                    .rev()
                    .find(|l| {
                        l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                            && is_mapped(l.wl_surface())
                    })
                    .cloned()
            })
        })
    }

    /// Gives a layer surface keyboard focus.
    pub fn focus_layer(&mut self, layer: &LayerSurface) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let target = KeyboardFocusTarget::Surface(layer.wl_surface().clone());
        keyboard.set_focus(self, Some(target), SERIAL_COUNTER.next_serial());
        self.layer_focus = Some(layer.clone());
    }

    /// Once per event-loop iteration: drops dead layer surfaces, gives an
    /// exclusive layer surface the keyboard, and hands focus back to the
    /// top window when the focused layer surface goes away or stops
    /// wanting keys.
    pub fn refresh_layers(&mut self) {
        for output in self.space.outputs() {
            layer_map_for_output(output).cleanup();
        }
        if let Some(exclusive) = self.exclusive_layer() {
            if self.layer_focus.as_ref() != Some(&exclusive) {
                self.focus_layer(&exclusive);
            }
            return;
        }
        let Some(layer) = self.layer_focus.clone() else {
            return;
        };
        let keeps_focus = layer.alive()
            && is_mapped(layer.wl_surface())
            && layer.cached_state().keyboard_interactivity != KeyboardInteractivity::None;
        if keeps_focus {
            return;
        }
        self.layer_focus = None;
        // Only if the layer surface still had focus (nothing else took it).
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        let had_focus = match &focus {
            Some(KeyboardFocusTarget::Surface(s)) => s == layer.wl_surface() || !s.alive(),
            Some(KeyboardFocusTarget::X11(_)) => false,
            None => true,
        };
        if had_focus {
            let top = self
                .space
                .elements()
                .rev()
                .find(|w| window_id(w).is_some())
                .cloned();
            self.focus_window(top.as_ref());
        }
    }
}
