//! Public plugin API for Waycore.
//!
//! This crate is what plugins compile against: the [`Plugin`] trait and the
//! role traits ([`WindowManager`], [`Decorator`], [`InputFilter`]), the
//! [`Event`] and [`Command`] enums, the [`Context`] handle, and plain-data
//! snapshots such as [`WindowInfo`]. See DESIGN.md sections 5 to 7.
//!
//! Rule: this crate must never depend on `smithay`. Plugins see ids and
//! plain-data snapshots only, so Smithay upgrades never break them.
//!
//! The API has four verbs:
//! - **observe**: [`Plugin::on_event`] receives [`Event`]s after a change is complete;
//! - **answer**: role hooks such as [`WindowManager::place`] return a decision;
//! - **issue**: [`Context::run`] queues a [`Command`];
//! - **query**: [`Context::windows`], [`Context::focused`], ... read a snapshot.

mod command;
mod context;
mod deco;
mod event;
mod geometry;
mod input;
mod plugin;

pub use command::{Command, OutputConfig, WindowStateChange};
pub use context::{Context, PluginConfig, Settings, World};
pub use deco::{Canvas, Color, DecoAction, DecoLayout, DecoMode, DecoRegion, Insets, Primitive};
pub use event::Event;
pub use geometry::{Edges, Point, Rect, Size};
pub use input::{Flow, KeyEvent, Modifiers, PointerEvent};
pub use plugin::{
    Decorator, InputFilter, Placement, Plugin, PluginError, PluginInfo, RequestReply, WindowManager,
    WindowRequest,
};

use std::fmt;

use serde::{Deserialize, Serialize};

/// The plugin API version. The host refuses plugins built for another major
/// version (DESIGN.md section 6, "Versioning").
pub const API_VERSION: (u32, u32) = (0, 1);

/// A stable handle to one window.
///
/// Ids are never reused within a session, so a stale id simply stops
/// matching any window instead of pointing at the wrong one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u64);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "window#{}", self.0)
    }
}

/// A stable handle to one output (monitor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OutputId(pub u64);

/// A snapshot of one window, as plugins and IPC clients see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: WindowId,
    /// The app's id, usually its desktop file name (`org.gnome.Nautilus`).
    pub app_id: String,
    pub title: String,
    /// The client's own content, in global coordinates.
    pub rect: Rect,
    /// What you see: the content plus server-side decorations. Equal to
    /// `rect` for windows that draw their own decorations.
    pub frame: Rect,
    pub focused: bool,
    pub maximized: bool,
    /// Who draws this window's title bar right now.
    pub decorations: DecoMode,
}

/// A snapshot of one output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputInfo {
    pub id: OutputId,
    /// Connector name, e.g. `DP-1`, or `winit` when nested.
    pub name: String,
    /// Where the output sits in the global coordinate plane, in logical pixels.
    pub rect: Rect,
    /// The part of `rect` not reserved by panels and docks (their
    /// layer-shell *exclusive zones*). Place and size windows inside it.
    pub work_area: Rect,
}
