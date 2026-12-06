//! Input device configuration and keyboard LED synchronization.

use smithay::{
    input::keyboard::LedState,
    reexports::input::{self, DeviceCapability},
};

use crate::{Waycore, backend::Backend};

use super::UdevData;

impl UdevData {
    /// Caps Lock / Num Lock lights.
    pub fn set_leds(&mut self, leds: LedState) {
        for device in &mut self.input_devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(leds.into());
            }
        }
    }

    /// Applies the touchpad and mouse settings to every input device.
    pub fn apply_input_config(&mut self, config: &crate::config::Input) {
        for device in &mut self.input_devices {
            configure_device(device, config);
        }
    }
}

impl Waycore {
    /// A keyboard, mouse or touchpad appeared (also once per device at
    /// startup and after every VT switch back).
    pub(super) fn input_device_added(&mut self, mut device: input::Device) {
        configure_device(&mut device, &self.config.input);
        let leds = self.seat.get_keyboard().map(|k| k.led_state());
        let Backend::Udev(data) = &mut self.backend else {
            return;
        };
        if let Some(leds) = leds
            && device.has_capability(DeviceCapability::Keyboard)
        {
            device.led_update(leds.into());
        }
        tracing::debug!(name = %device.name(), "input device added");
        data.input_devices.push(device);
    }
}

/// Applies touchpad or mouse settings to one device. Settings a device
/// doesn't support are skipped.
fn configure_device(device: &mut input::Device, config: &crate::config::Input) {
    let name = device.name().to_string();
    let check = |what: &str, result: Result<(), input::DeviceConfigError>| {
        if let Err(err) = result {
            tracing::debug!(device = name, what, ?err, "input setting not supported");
        }
    };
    // libinput reports tap fingers only for touchpads.
    if device.config_tap_finger_count() > 0 {
        let t = &config.touchpad;
        check("tap", device.config_tap_set_enabled(t.tap));
        check(
            "natural_scroll",
            device.config_scroll_set_natural_scroll_enabled(t.natural_scroll),
        );
        check(
            "disable_while_typing",
            device.config_dwt_set_enabled(t.disable_while_typing),
        );
        check("accel_speed", device.config_accel_set_speed(t.accel_speed));
    } else if device.has_capability(DeviceCapability::Pointer) {
        let m = &config.mouse;
        check(
            "natural_scroll",
            device.config_scroll_set_natural_scroll_enabled(m.natural_scroll),
        );
        check("accel_speed", device.config_accel_set_speed(m.accel_speed));
    }
}
