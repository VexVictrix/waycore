//! Session environment: making apps (and D-Bus) find Waycore.
//!
//! Apps find the compositor through environment variables, mainly
//! `WAYLAND_DISPLAY`. Programs Waycore starts itself get them directly
//! ([`SessionEnv::vars`] is added to every spawned child). But many desktop
//! apps are started by the **D-Bus session bus** instead: `gnome-terminal` is
//! only a launcher that asks the bus for `org.gnome.Terminal`, and the bus
//! starts `gnome-terminal-server`. That server is a child of the bus (or of
//! `systemd --user`), not of Waycore, so it only sees Waycore's variables if
//! we push them into the bus's *activation environment* and systemd's
//! environment. That's what [`SessionEnv::export`] does, like
//! `dbus-update-activation-environment --systemd` (DESIGN.md section 8).
//!
//! **Nested safety.** Your host desktop shares the same session bus and
//! `systemd --user`. Exporting `WAYLAND_DISPLAY=wayland-2` there would send
//! your real desktop's D-Bus-started apps into Waycore. So when nested we
//! export only to a *private* bus (run `dbus-run-session cargo run`), and
//! never to systemd.

use std::{collections::HashMap, ffi::OsStr, path::Path};

use zbus::blocking::Connection;

use crate::Desktop;

/// The variables Waycore sets for its session.
pub struct SessionEnv {
    vars: Vec<(String, String)>,
    /// Names exported to systemd, to clean up again on exit.
    exported_to_systemd: Vec<String>,
    /// What systemd had for those names before (`NAME=value`), to restore
    /// on exit. Another session of the same user (GNOME on another VT)
    /// shares `systemd --user`; unsetting its WAYLAND_DISPLAY would break it.
    systemd_previous: Vec<String>,
    /// The optional systemd target, `<desktop id>-session.target`.
    target: String,
    /// `target` was started and must be stopped on exit.
    target_started: bool,
    /// The "nested on the host's bus" warning was shown (export runs again
    /// when Xwayland is up).
    warned_nested: bool,
}

/// Where to export the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportTargets {
    pub dbus: bool,
    pub systemd: bool,
}

/// Decides where to export. On hardware: both. Nested: only a private bus.
pub fn export_targets(nested: bool, private_bus: bool) -> ExportTargets {
    ExportTargets {
        dbus: !nested || private_bus,
        systemd: !nested,
    }
}

/// Whether `bus_address` points somewhere other than the login session's
/// standard bus at `$XDG_RUNTIME_DIR/bus`, e.g. a bus from `dbus-run-session`.
pub fn is_private_bus(bus_address: Option<&str>, runtime_dir: Option<&str>) -> bool {
    let Some(address) = bus_address.filter(|a| !a.is_empty()) else {
        // Unset: libraries fall back to $XDG_RUNTIME_DIR/bus, the shared one.
        return false;
    };
    match runtime_dir {
        Some(dir) => !address.contains(&format!("{}/bus", dir.trim_end_matches('/'))),
        None => true,
    }
}

impl SessionEnv {
    /// Builds the variable set for a Wayland socket name such as `wayland-1`.
    ///
    /// The desktop's optional systemd user target, `<id>-session.target`
    /// (DESIGN.md section 8, step 5), binds `graphical-session.target`, so
    /// user services that wait for a graphical session (portals,
    /// notification daemons, polkit agents) start and stop with it.
    pub fn new(socket_name: &OsStr, desktop: &Desktop) -> Self {
        let vars = vec![
            (
                "WAYLAND_DISPLAY".into(),
                socket_name.to_string_lossy().into_owned(),
            ),
            ("XDG_SESSION_TYPE".into(), "wayland".into()),
            // Portals and some apps pick behaviour by desktop name.
            ("XDG_CURRENT_DESKTOP".into(), desktop.name().into()),
            ("XDG_SESSION_DESKTOP".into(), desktop.id().into()),
        ];
        Self {
            vars,
            exported_to_systemd: Vec::new(),
            systemd_previous: Vec::new(),
            target: desktop.session_target(),
            target_started: false,
            warned_nested: false,
        }
    }

    /// Adds (or replaces) a variable, e.g. `WAYCORE_SOCKET`. Call before
    /// [`SessionEnv::export`].
    pub fn add(&mut self, name: &str, value: &str) {
        self.vars.retain(|(k, _)| k != name);
        self.vars.push((name.into(), value.into()));
    }

    /// The variables to give every child process.
    pub fn vars(&self) -> &[(String, String)] {
        &self.vars
    }

    /// Warns loudly if there is no D-Bus session bus at all. Without one,
    /// gnome-terminal and most GNOME apps can't start.
    pub fn check_dbus() {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .filter(|a| !a.is_empty());
        let default_socket = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| Path::new(&dir).join("bus"));
        if address.is_none() && !default_socket.is_some_and(|p| p.exists()) {
            tracing::warn!(
                "no D-Bus session bus found (DBUS_SESSION_BUS_ADDRESS is unset and $XDG_RUNTIME_DIR/bus \
                 doesn't exist). Many apps, including gnome-terminal, won't start. \
                 Start Waycore with `dbus-run-session waycore`."
            );
        }
    }

    /// Pushes the variables into the D-Bus activation environment and
    /// systemd's user environment, as `targets` allows.
    ///
    /// Blocking: call it before the event loop starts, never from a handler.
    /// Failures are logged, never fatal.
    pub fn export(&mut self, nested: bool) {
        let private_bus = is_private_bus(
            std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
            std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        );
        let targets = export_targets(nested, private_bus);
        if nested && !targets.dbus && !std::mem::replace(&mut self.warned_nested, true) {
            tracing::warn!(
                "nested on your desktop's own D-Bus session: not exporting WAYLAND_DISPLAY there, \
                 or your desktop's apps would open inside Waycore. D-Bus-started apps \
                 (gnome-terminal, Nautilus) will open on the host instead. \
                 For a private bus, run: dbus-run-session cargo run"
            );
        }
        if !targets.dbus && !targets.systemd {
            return;
        }

        let connection = match Connection::session() {
            Ok(connection) => connection,
            Err(err) => {
                tracing::warn!(%err, "can't connect to the D-Bus session bus; environment not exported");
                return;
            }
        };

        if targets.dbus {
            let vars: HashMap<&str, &str> = self.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            match connection.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "UpdateActivationEnvironment",
                &(vars,),
            ) {
                Ok(_) => tracing::info!("exported the session environment to D-Bus"),
                Err(err) => tracing::warn!(%err, "failed to update the D-Bus activation environment"),
            }
        }

        if targets.systemd {
            // Only names not snapshotted by an earlier export (Waycore exports
            // again when Xwayland adds DISPLAY); the others now hold our values.
            let new_names: Vec<String> = self
                .vars
                .iter()
                .map(|(k, _)| k.clone())
                .filter(|k| !self.exported_to_systemd.contains(k))
                .collect();
            let previous: Vec<String> = systemd_environment(&connection)
                .into_iter()
                .filter(|kv| {
                    kv.split_once('=')
                        .is_some_and(|(k, _)| new_names.iter().any(|n| n == k))
                })
                .collect();
            self.systemd_previous.extend(previous.iter().cloned());
            if !previous.is_empty() {
                tracing::warn!(
                    ?previous,
                    "systemd --user already has session variables (another session of yours is running?); \
                     they'll be restored when Waycore exits"
                );
            }
            let assignments: Vec<String> = self.vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
            match connection.call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "SetEnvironment",
                &(assignments,),
            ) {
                Ok(_) => {
                    tracing::info!("exported the session environment to systemd --user");
                    self.exported_to_systemd = self.vars.iter().map(|(k, _)| k.clone()).collect();
                    if !self.target_started {
                        self.target_started = systemd_unit(&connection, "StartUnit", &self.target);
                    }
                }
                // Expected without systemd (seatd/elogind systems).
                Err(err) => tracing::info!(%err, "systemd --user not available; skipped"),
            }
        }
    }
}

impl Drop for SessionEnv {
    /// Removes our variables from systemd again, so a stale `WAYLAND_DISPLAY`
    /// doesn't leak into the next session (DESIGN.md section 8, step 7).
    ///
    /// The D-Bus activation environment can't unset variables; a private bus
    /// goes away with Waycore anyway, and on a real login the next compositor
    /// overwrites them.
    fn drop(&mut self) {
        if self.target_started
            && let Ok(connection) = Connection::session()
        {
            systemd_unit(&connection, "StopUnit", &self.target);
        }
        if self.exported_to_systemd.is_empty() {
            return;
        }
        let previous = std::mem::take(&mut self.systemd_previous);
        // Unset only what wasn't there before; put back what was.
        let names: Vec<String> = std::mem::take(&mut self.exported_to_systemd)
            .into_iter()
            .filter(|name| !previous.iter().any(|kv| kv.starts_with(&format!("{name}="))))
            .collect();
        let result = Connection::session().and_then(|connection| {
            connection.call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "UnsetAndSetEnvironment",
                &(names, previous),
            )
        });
        match result {
            Ok(_) => tracing::info!("removed the session environment from systemd --user"),
            Err(err) => tracing::warn!(%err, "failed to unset the systemd environment"),
        }
    }
}

/// systemd's current user environment, as `NAME=value` strings.
fn systemd_environment(connection: &Connection) -> Vec<String> {
    let reply = connection.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &("org.freedesktop.systemd1.Manager", "Environment"),
    );
    reply
        .ok()
        .and_then(|msg| msg.body().deserialize::<zbus::zvariant::OwnedValue>().ok())
        .and_then(|value| Vec::<String>::try_from(value).ok())
        .unwrap_or_default()
}

/// Starts or stops a systemd user unit. Returns whether it worked; a missing
/// unit file is normal (not installed) and only logged.
fn systemd_unit(connection: &Connection, method: &str, unit: &str) -> bool {
    match connection.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        method,
        &(unit, "replace"),
    ) {
        Ok(_) => {
            tracing::info!(unit, method, "systemd user unit");
            true
        }
        Err(err) => {
            tracing::info!(unit, method, %err, "systemd user unit not available; skipped");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNTIME: Option<&str> = Some("/run/user/1000");

    #[test]
    fn standard_bus_is_not_private() {
        assert!(!is_private_bus(Some("unix:path=/run/user/1000/bus"), RUNTIME));
        assert!(!is_private_bus(None, RUNTIME));
        assert!(!is_private_bus(Some(""), RUNTIME));
    }

    #[test]
    fn dbus_run_session_bus_is_private() {
        assert!(is_private_bus(
            Some("unix:path=/tmp/dbus-AbCdEf,guid=0123456789abcdef"),
            RUNTIME
        ));
        assert!(is_private_bus(Some("unix:abstract=/tmp/dbus-xyz"), RUNTIME));
    }

    #[test]
    fn hardware_exports_everywhere() {
        assert_eq!(
            export_targets(false, false),
            ExportTargets {
                dbus: true,
                systemd: true
            }
        );
    }

    #[test]
    fn nested_never_touches_host_bus_or_systemd() {
        assert_eq!(
            export_targets(true, false),
            ExportTargets {
                dbus: false,
                systemd: false
            }
        );
        assert_eq!(
            export_targets(true, true),
            ExportTargets {
                dbus: true,
                systemd: false
            }
        );
    }

    /// Reads (never writes) the real systemd user environment. Ignored by
    /// default: it needs a running `systemd --user`.
    #[test]
    #[ignore]
    fn reads_systemd_environment() {
        let connection = Connection::session().unwrap();
        let env = systemd_environment(&connection);
        assert!(
            env.iter()
                .any(|kv| kv.starts_with("PATH=") || kv.starts_with("HOME=")),
            "{env:?}"
        );
    }

    #[test]
    fn env_contains_socket_and_desktop() {
        let env = SessionEnv::new(OsStr::new("wayland-3"), &Desktop::waycore());
        assert!(
            env.vars()
                .contains(&("WAYLAND_DISPLAY".into(), "wayland-3".into()))
        );
        assert!(
            env.vars()
                .contains(&("XDG_CURRENT_DESKTOP".into(), "Waycore".into()))
        );
    }
}
