//! [`Command`]: everything that can change the compositor.

use serde::{Deserialize, Serialize};

use crate::{Edges, OutputId, Point, Rect, WindowId};

/// Something the compositor should do.
///
/// Keybindings, IPC, D-Bus and plugins all go through this one enum, so a
/// feature added here is reachable from every entry point. Commands are queued
/// and applied by the core in order. A command for a window that no longer
/// exists is logged and skipped, never a crash.
///
/// In JSON (IPC) a command looks like `{"spawn": {"cmd": ["foot"]}}`,
/// `"quit"` or `{"close": 3}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Command {
    /// Start a program. `cmd[0]` is the program, the rest its arguments
    /// (no shell). `env` is added to Waycore's own environment.
    Spawn {
        cmd: Vec<String>,
        #[serde(default)]
        env: Vec<(String, String)>,
    },
    /// Start the terminal from `programs.terminal`.
    SpawnTerminal,
    /// Run a program in the configured terminal, passing its arguments directly.
    SpawnInTerminal { cmd: Vec<String> },
    /// Stop the compositor.
    Quit,
    /// Read the config file again and restart the plugins with it.
    ReloadConfig,
    /// Give a window keyboard focus and raise it to the top.
    Focus(WindowId),
    /// Politely ask a window to close (like clicking its close button).
    /// The app may ask to save first, or ignore it.
    Close(WindowId),
    /// Disconnect the window's app at once. All its windows go away.
    Kill(WindowId),
    /// Place and size a window. The rect is the *frame* (decorations
    /// included); the core subtracts the decorations before telling the app.
    SetGeometry(WindowId, Rect),
    /// Move a window's frame to a point, keeping its size.
    Move(WindowId, Point),
    /// Put a window on top of the others without focusing it.
    Raise(WindowId),
    /// Maximize, restore, ...
    SetState(WindowId, WindowStateChange),
    /// Start dragging a window with the pointer button that is held right now.
    /// Ignored when no button is held.
    BeginInteractiveMove(WindowId),
    /// Start resizing a window from these edges with the held pointer button.
    BeginInteractiveResize(WindowId, Edges),
    /// Change a monitor's mode, position, scale or rotation. Fields left
    /// `None` keep their current value. Lasts until the config is reloaded.
    SetOutputConfig(OutputId, OutputConfig),
}

/// Monitor settings for [`Command::SetOutputConfig`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    /// Width, height and optionally refresh rate (Hz).
    pub mode: Option<(i32, i32, Option<f64>)>,
    pub position: Option<Point>,
    pub scale: Option<f64>,
    /// `"normal"`, `"90"`, `"180"`, `"270"`, `"flipped"`, `"flipped-90"`, ...
    pub transform: Option<String>,
}

/// A change of window state for [`Command::SetState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WindowStateChange {
    Minimize,
    Unminimize,
    Maximize,
    Unmaximize,
    ToggleMaximize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Command {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn json_shape() {
        assert_eq!(
            parse(r#"{"spawn":{"cmd":["foot"]}}"#),
            Command::Spawn {
                cmd: vec!["foot".into()],
                env: vec![]
            }
        );
        assert_eq!(parse(r#""quit""#), Command::Quit);
        assert_eq!(parse(r#""spawn_terminal""#), Command::SpawnTerminal);
        assert_eq!(
            parse(r#"{"spawn_in_terminal":{"cmd":["app","two words"]}}"#),
            Command::SpawnInTerminal {
                cmd: vec!["app".into(), "two words".into()]
            }
        );
        assert_eq!(parse(r#"{"close":3}"#), Command::Close(WindowId(3)));
        assert_eq!(
            parse(r#"{"set_state":[3,"minimize"]}"#),
            Command::SetState(WindowId(3), WindowStateChange::Minimize)
        );
        assert_eq!(
            parse(r#"{"set_state":[3,"unminimize"]}"#),
            Command::SetState(WindowId(3), WindowStateChange::Unminimize)
        );
        assert_eq!(
            parse(r#"{"set_state":[3,"toggle_maximize"]}"#),
            Command::SetState(WindowId(3), WindowStateChange::ToggleMaximize)
        );
        assert_eq!(
            parse(r#"{"set_output_config":[1,{"scale":2.0}]}"#),
            Command::SetOutputConfig(
                OutputId(1),
                OutputConfig {
                    scale: Some(2.0),
                    ..Default::default()
                }
            )
        );
    }
}
