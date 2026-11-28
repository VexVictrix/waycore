//! [`Event`]: what plugins (and IPC subscribers) can observe.

use serde::{Deserialize, Serialize};

use crate::{OutputInfo, WindowId, WindowInfo};

/// Something that happened.
///
/// Events are queued as state changes happen and delivered once per
/// event-loop iteration, after the change is complete, so a plugin never sees
/// a half-updated world.
///
/// In JSON (IPC) an event carries its name in `"type"`, e.g.
/// `{"type": "window_closed", "id": 3}`. Subscribe with those names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Event {
    /// Plugins were (re)started. Sent once after every plugin's `init`.
    Startup,
    /// The config file was read again. Plugins have already been restarted
    /// with the new config; observers get this to react further.
    ConfigReloaded,
    /// A window appeared on screen for the first time.
    WindowOpened {
        window: WindowInfo,
    },
    WindowClosed {
        id: WindowId,
    },
    WindowTitleChanged {
        id: WindowId,
        title: String,
    },
    WindowAppIdChanged {
        id: WindowId,
        app_id: String,
    },
    FocusChanged {
        old: Option<WindowId>,
        new: Option<WindowId>,
    },
    OutputAdded {
        output: OutputInfo,
    },
    /// A monitor was unplugged.
    OutputRemoved {
        id: crate::OutputId,
    },
    /// A [`DecoAction::Custom`](crate::DecoAction::Custom) region was clicked.
    DecorationClicked {
        id: WindowId,
        region: u32,
    },
}

impl Event {
    /// The name used in JSON and for IPC subscriptions.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::ConfigReloaded => "config_reloaded",
            Self::WindowOpened { .. } => "window_opened",
            Self::WindowClosed { .. } => "window_closed",
            Self::WindowTitleChanged { .. } => "window_title_changed",
            Self::WindowAppIdChanged { .. } => "window_app_id_changed",
            Self::FocusChanged { .. } => "focus_changed",
            Self::OutputAdded { .. } => "output_added",
            Self::OutputRemoved { .. } => "output_removed",
            Self::DecorationClicked { .. } => "decoration_clicked",
        }
    }
}
