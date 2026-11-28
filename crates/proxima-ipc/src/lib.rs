//! IPC for Proxima.
//!
//! A Unix socket at `$XDG_RUNTIME_DIR/proxima-$WAYLAND_DISPLAY.sock` that speaks
//! newline-delimited JSON. The request and reply types live here so the
//! compositor and `proximactl` share one schema. See DESIGN.md section 6.
//!
//! Empty until milestone M3.
