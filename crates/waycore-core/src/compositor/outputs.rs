//! Monitor layout: where each output sits in the global coordinate plane,
//! and its mode, scale and rotation, from `[output."NAME"]` in config.
//!
//! *Logical* pixels are what windows are measured in; *physical* pixels are
//! the monitor's. A 3840x2160 monitor at scale 2 is 1920x1080 logical, so
//! apps draw at double resolution and look the same size as on a 1080p
//! screen. Rotating by 90 swaps width and height.
//!
//! Monitors without a `position` go left to right, in name order, after the
//! ones with a position.

use crate::config::ModeSpec;
use smithay::{
    output::{Output, Scale},
    utils::{Logical, Point, Size, Transform},
};
use waycore_api::{OutputConfig, OutputId, Rect};

use crate::{Waycore, compositor::windows::window_id, integration::plugins::output_id};

/// A transform name from config (see `crate::config::TRANSFORMS`).
pub fn parse_transform(name: &str) -> Option<Transform> {
    Some(match name {
        "normal" => Transform::Normal,
        "90" => Transform::_90,
        "180" => Transform::_180,
        "270" => Transform::_270,
        "flipped" => Transform::Flipped,
        "flipped-90" => Transform::Flipped90,
        "flipped-180" => Transform::Flipped180,
        "flipped-270" => Transform::Flipped270,
        _ => return None,
    })
}

/// Whole scales are sent to apps as integers, which every app understands.
fn to_scale(scale: f64) -> Scale {
    if scale.fract() == 0.0 {
        Scale::Integer(scale as i32)
    } else {
        Scale::Fractional(scale)
    }
}

/// An output's size in logical pixels for a scale and transform.
fn logical_size(output: &Output, scale: f64, transform: Transform) -> Size<i32, Logical> {
    let physical = output.current_mode().map(|m| m.size).unwrap_or_default();
    transform
        .transform_size(physical)
        .to_f64()
        .to_logical(scale)
        .to_i32_round()
}

impl Waycore {
    /// The settings for an output: the config file's, with any
    /// `SetOutputConfig` overrides on top.
    pub fn output_settings(&self, name: &str) -> crate::config::Output {
        let mut settings = self.config.output.get(name).cloned().unwrap_or_default();
        if let Some(o) = self.output_overrides.get(name) {
            settings.mode = o.mode.clone().or(settings.mode);
            settings.position = o.position.or(settings.position);
            settings.scale = o.scale.or(settings.scale);
            settings.transform = o.transform.clone().or(settings.transform);
        }
        settings
    }

    /// Applies mode, scale, rotation and position to every output, then
    /// makes sure every window is still on some output.
    pub fn apply_output_layout(&mut self) {
        let mut outputs: Vec<Output> = self.space.outputs().cloned().collect();
        outputs.sort_by_key(|o| o.name());

        let mut placed = Vec::new();
        for output in &outputs {
            let settings = self.output_settings(&output.name());
            if let Some(spec) = settings.mode.as_deref().and_then(ModeSpec::parse) {
                self.backend.set_output_mode(output, spec);
            }
            let scale = settings.scale.unwrap_or(1.0);
            // The winit window is drawn upside down by OpenGL and keeps the
            // transform its backend set; only hardware outputs rotate.
            let transform = match &self.backend {
                crate::backend::Backend::Winit(_) => output.current_transform(),
                _ => settings
                    .transform
                    .as_deref()
                    .and_then(parse_transform)
                    .unwrap_or(Transform::Normal),
            };
            let size = logical_size(output, scale, transform);
            placed.push((output.clone(), settings.position, scale, transform, size));
        }

        // Explicit positions first; the rest follow to the right of them.
        let mut next_x = placed
            .iter()
            .filter_map(|(_, pos, _, _, size)| pos.map(|[x, _]| x + size.w))
            .max()
            .unwrap_or(0);
        for (output, position, scale, transform, size) in placed {
            let loc: Point<i32, Logical> = match position {
                Some([x, y]) => (x, y).into(),
                None => {
                    let loc = (next_x, 0).into();
                    next_x += size.w;
                    loc
                }
            };
            output.change_current_state(None, Some(transform), Some(to_scale(scale)), Some(loc));
            self.space.map_output(&output, loc);
        }

        self.clamp_pointer();
        self.fixup_window_positions();
        // Output sizes may have changed: lay panels out again. This also
        // refits maximized windows when a work area changed.
        self.layers_changed();
        self.rearrange();
        self.queue_redraw();
    }

    /// `Command::SetOutputConfig`: remembers the settings and applies them.
    pub fn set_output_config(&mut self, id: OutputId, config: OutputConfig) {
        let Some(output) = self.space.outputs().find(|o| output_id(o) == id).cloned() else {
            tracing::warn!(?id, "SetOutputConfig: no such output");
            return;
        };
        if let Some(t) = &config.transform
            && parse_transform(t).is_none()
        {
            tracing::warn!(transform = t, "SetOutputConfig: unknown transform");
            return;
        }
        let entry = self.output_overrides.entry(output.name()).or_default();
        if let Some((w, h, hz)) = config.mode {
            entry.mode = Some(match hz {
                Some(hz) => format!("{w}x{h}@{hz}"),
                None => format!("{w}x{h}"),
            });
        }
        if let Some(p) = config.position {
            entry.position = Some([p.x, p.y]);
        }
        if let Some(scale) = config.scale {
            entry.scale = Some(scale.clamp(0.25, 8.0));
        }
        if let Some(t) = config.transform {
            entry.transform = Some(t);
        }
        self.apply_output_layout();
    }

    /// Moves windows that ended up on no output (a monitor was unplugged or
    /// moved) onto the first one.
    pub fn fixup_window_positions(&mut self) {
        let outputs: Vec<Rect> = self.output_infos().into_iter().map(|o| o.rect).collect();
        let Some(first) = outputs.first().copied() else {
            return;
        };
        let lost: Vec<_> = self
            .space
            .elements()
            .filter(|w| {
                self.frame_rect(w).is_some_and(|f| {
                    !outputs
                        .iter()
                        .any(|o| f.x < o.x + o.w && o.x < f.x + f.w && f.y < o.y + o.h && o.y < f.y + f.h)
                })
            })
            .cloned()
            .collect();
        for window in lost {
            let insets = self.insets(&window);
            tracing::debug!(id = ?window_id(&window), "window was off-screen; moved back");
            self.space.map_element(
                window,
                (first.x + 40 + insets.left, first.y + 40 + insets.top),
                false,
            );
        }
    }

    /// Keeps the pointer on some output.
    pub fn clamp_pointer(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = pointer.current_location();
        let clamped = self.clamp_to_outputs(location);
        if clamped != location {
            let under = self.surface_under(clamped);
            pointer.motion(
                self,
                under,
                &smithay::input::pointer::MotionEvent {
                    location: clamped,
                    serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                    time: smithay::backend::input::InputTime::from_millis(
                        self.start_time.elapsed().as_millis() as u32,
                    ),
                },
            );
            pointer.frame(self);
        }
    }

    /// The nearest point inside any output.
    pub fn clamp_to_outputs(&self, p: Point<f64, Logical>) -> Point<f64, Logical> {
        let mut best = p;
        let mut best_dist = f64::INFINITY;
        for output in self.space.outputs() {
            let Some(g) = self.space.output_geometry(output) else {
                continue;
            };
            let x = p.x.clamp(f64::from(g.loc.x), f64::from(g.loc.x + g.size.w) - 1.0);
            let y = p.y.clamp(f64::from(g.loc.y), f64::from(g.loc.y + g.size.h) - 1.0);
            let dist = (x - p.x).powi(2) + (y - p.y).powi(2);
            if dist < best_dist {
                best_dist = dist;
                best = (x, y).into();
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_config_transform_parses() {
        for name in crate::config::TRANSFORMS {
            assert!(parse_transform(name).is_some(), "{name}");
        }
        assert_eq!(parse_transform("sideways"), None);
    }

    #[test]
    fn whole_scales_are_integers() {
        assert!(matches!(to_scale(2.0), Scale::Integer(2)));
        assert!(matches!(to_scale(1.5), Scale::Fractional(_)));
    }
}
