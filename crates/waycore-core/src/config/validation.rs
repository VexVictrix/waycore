//! Semantic validation beyond the TOML schema.

use super::{Config, ModeSpec, Output, TRANSFORMS};

impl Output {
    pub(super) fn validate(&self, name: &str) -> Result<(), String> {
        if let Some(mode) = &self.mode
            && ModeSpec::parse(mode).is_none()
        {
            return Err(format!(
                "output {name:?}: mode {mode:?} is not like \"1920x1080\" or \"1920x1080@60\""
            ));
        }
        if let Some(scale) = self.scale
            && !(0.25..=8.0).contains(&scale)
        {
            return Err(format!("output {name:?}: scale {scale} is outside 0.25 to 8"));
        }
        if let Some(t) = &self.transform
            && !TRANSFORMS.contains(&t.as_str())
        {
            return Err(format!(
                "output {name:?}: transform {t:?} is not one of {}",
                TRANSFORMS.join(", ")
            ));
        }
        Ok(())
    }
}

impl Config {
    pub(super) fn validate(&self) -> Result<(), String> {
        for (name, output) in &self.output {
            output.validate(name)?;
        }
        for (what, speed) in [
            ("touchpad", self.input.touchpad.accel_speed),
            ("mouse", self.input.mouse.accel_speed),
        ] {
            if !(-1.0..=1.0).contains(&speed) {
                return Err(format!("input.{what}.accel_speed {speed} is outside -1.0 to 1.0"));
            }
        }
        Ok(())
    }
}
