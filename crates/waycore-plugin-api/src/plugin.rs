//! The plugin traits.
//!
//! Every plugin implements [`Plugin`]. A plugin that fills a *role* also
//! implements that role's trait:
//! - [`WindowManager`]: exactly one is active; decides where windows go.
//! - [`Decorator`]: exactly one (or none) is active; draws server-side frames.
//! - [`InputFilter`]: any number, in priority order; can swallow keys and clicks.
//!
//! Plain observers implement only [`Plugin`] and react to events.
//!
//! **Never block in a hook.** Every hook runs on the compositor thread, inside
//! the frame budget. A hook that panics gets its plugin disabled; the session
//! keeps running.

use std::fmt;

use crate::{
    Canvas, Context, DecoLayout, DecoMode, Event, Flow, KeyEvent, OutputId, Point, PointerEvent, Rect, Size,
    WindowId, WindowInfo,
};

/// Describes a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInfo {
    /// Unique name, used in `config.toml` (`wm = "floating"`) and for the
    /// plugin's own config table (`[plugin.floating]`).
    pub name: &'static str,
    pub version: &'static str,
    /// The [`API_VERSION`](crate::API_VERSION) the plugin was built against.
    pub api_version: (u32, u32),
}

/// A plugin failed to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError(pub String);

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PluginError {}

pub trait Plugin: 'static {
    fn info(&self) -> PluginInfo;

    /// Called once after loading, and again after every config reload (the
    /// plugin is recreated then). Read your config here.
    fn init(&mut self, _cx: &mut Context) -> Result<(), PluginError> {
        Ok(())
    }

    fn on_event(&mut self, _cx: &mut Context, _event: &Event) {}

    fn shutdown(&mut self, _cx: &mut Context) {}
}

/// Where a new window should appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// The frame's top-left corner, global coordinates.
    pub position: Point,
    /// The frame's size, or `None` to keep the size the app picked.
    pub size: Option<Size>,
}

/// Something a client asked for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WindowRequest {
    /// The app wants to be dragged (its own title bar was pressed).
    Move(WindowId),
    /// The app wants to be resized (its own border was pressed).
    Resize(WindowId),
    Maximize(WindowId),
    Unmaximize(WindowId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestReply {
    Allow,
    Deny,
}

pub trait WindowManager: Plugin {
    /// A new window is about to appear. `win` already has the size the app
    /// picked (in `rect` and `frame`); decide where it goes.
    fn place(&mut self, cx: &mut Context, win: &WindowInfo) -> Placement;

    /// Outputs or the window set changed. Return new frames for the windows
    /// that should move; an empty list leaves everything where it is (what a
    /// floating WM does).
    fn arrange(&mut self, _cx: &mut Context, _output: OutputId) -> Vec<(WindowId, Rect)> {
        Vec::new()
    }

    /// A client asked to move, resize or maximize itself.
    fn on_request(&mut self, _cx: &mut Context, _req: &WindowRequest) -> RequestReply {
        RequestReply::Allow
    }
}

pub trait Decorator: Plugin {
    /// Decide who draws the frame. `client_pref` is what the app asked for
    /// (`None`: no preference). The app may still draw its own regardless.
    fn mode(&mut self, cx: &mut Context, win: &WindowInfo, client_pref: Option<DecoMode>) -> DecoMode;

    /// The frame's insets and clickable regions for this window. Insets
    /// should not depend on the window's size.
    fn layout(&mut self, cx: &mut Context, win: &WindowInfo) -> DecoLayout;

    /// Draw the frame. The canvas has the frame's size; the content area (the
    /// insets' inside) is covered by the app and needn't be drawn. Called only
    /// when the title, focus, size or maximized state changed.
    fn draw(&mut self, cx: &mut Context, win: &WindowInfo, canvas: &mut Canvas);
}

pub trait InputFilter: Plugin {
    fn on_key(&mut self, _cx: &mut Context, _key: &KeyEvent) -> Flow {
        Flow::Pass
    }

    fn on_pointer(&mut self, _cx: &mut Context, _event: &PointerEvent) -> Flow {
        Flow::Pass
    }
}
