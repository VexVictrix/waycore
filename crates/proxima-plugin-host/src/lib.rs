//! Plugin host for Proxima.
//!
//! Holds the role slots (one window manager, one decorator), the observers and
//! the priority-ordered input filters, queues events, and catches plugin panics
//! so a failing plugin is disabled instead of crashing the session.
//! Later it also hosts WASM plugins via `wasmtime`. See DESIGN.md section 5.
//!
//! Empty until milestone M3.
