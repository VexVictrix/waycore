//! IPC for Proxima: the message types shared by the compositor and `proximactl`.
//!
//! The socket lives at `$XDG_RUNTIME_DIR/proxima-$WAYLAND_DISPLAY.sock` and is
//! exported to apps as `$PROXIMA_SOCKET`. It speaks newline-delimited JSON:
//! one [`Request`] per line in, one [`Reply`] per line out. After a
//! `subscribe`, the server also sends a [`Reply::Event`] line for every
//! matching event, until the client disconnects.
//!
//! ```text
//! → {"command":{"spawn":{"cmd":["nautilus"]}}}
//! ← "ok"
//! → {"query":"windows"}
//! ← {"windows":[{"id":1,"app_id":"foot",...}]}
//! → {"subscribe":["window_opened","focus_changed"]}
//! ← "ok"
//! ← {"event":{"type":"focus_changed","old":1,"new":2}}
//! ```
//!
//! A client that can't keep up (its socket buffer is full) is disconnected:
//! the compositor never waits for an IPC client.

use std::path::PathBuf;

pub use proxima_plugin_api::{Command, Event, OutputInfo, WindowInfo};
use serde::{Deserialize, Serialize};

/// The environment variable that holds the socket path.
pub const SOCKET_ENV: &str = "PROXIMA_SOCKET";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// Run a command. Replies `"ok"` once it is queued (it runs right after).
    Command(Command),
    Query(Query),
    /// Receive events with these names (see `Event::name`); an empty list
    /// means every event.
    Subscribe(Vec<String>),
    /// Save the next frame as a PNG at this path (for debugging; a real
    /// screenshot protocol comes after the MVP). Replies once it is written.
    Screenshot(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Query {
    Windows,
    Outputs,
    Focused,
    Plugins,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok,
    Error(String),
    Windows(Vec<WindowInfo>),
    Outputs(Vec<OutputInfo>),
    Focused(Option<WindowInfo>),
    Plugins(Vec<String>),
    Version(String),
    Event(Event),
}

/// The socket path for a Wayland display name such as `wayland-1`.
pub fn socket_path(wayland_display: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join(format!("proxima-{wayland_display}.sock")))
}

/// Encodes one message as a JSON line (with the trailing newline).
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut line = serde_json::to_vec(msg).expect("IPC types always serialize");
    line.push(b'\n');
    line
}

#[cfg(test)]
mod tests {
    use proxima_plugin_api::WindowId;

    use super::*;

    #[test]
    fn requests_match_the_documented_json() {
        let parse = |s: &str| serde_json::from_str::<Request>(s).unwrap();
        assert_eq!(
            parse(r#"{"command":{"spawn":{"cmd":["nautilus"]}}}"#),
            Request::Command(Command::Spawn {
                cmd: vec!["nautilus".into()],
                env: vec![]
            })
        );
        assert_eq!(parse(r#"{"query":"windows"}"#), Request::Query(Query::Windows));
        assert_eq!(
            parse(r#"{"subscribe":["window_opened"]}"#),
            Request::Subscribe(vec!["window_opened".into()])
        );
    }

    #[test]
    fn replies_encode_as_lines() {
        assert_eq!(encode(&Reply::Ok), b"\"ok\"\n");
        let event = Reply::Event(Event::WindowClosed { id: WindowId(3) });
        assert_eq!(
            String::from_utf8(encode(&event)).unwrap(),
            "{\"event\":{\"type\":\"window_closed\",\"id\":3}}\n"
        );
    }
}
