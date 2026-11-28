//! Applying [`Command`]s, and the focus logic commands share with input.
//!
//! Commands are queued (`Proxima::commands`) by keybindings now, and by IPC
//! and plugins later. They are applied in order once per event-loop
//! iteration, never in the middle of handling another event.

use std::{ffi::OsStr, process::Stdio};

use proxima_plugin_api::Command;
use smithay::{desktop::Window, utils::SERIAL_COUNTER};

use crate::Proxima;

impl Proxima {
    /// Applies all queued commands, in order.
    pub fn apply_pending_commands(&mut self) {
        while let Some(command) = self.commands.pop_front() {
            self.apply_command(command);
        }
    }

    fn apply_command(&mut self, command: Command) {
        match command {
            Command::Spawn { cmd, env } => spawn(&cmd, &env, &self.socket_name),
            Command::Quit => self.quit(),
            Command::Close(id) => match self.window_by_id(id).as_ref().and_then(Window::toplevel) {
                // Asks politely; the client decides when (and whether) to close.
                Some(toplevel) => toplevel.send_close(),
                None => tracing::warn!(%id, "Close: no such window"),
            },
            Command::Focus(id) => match self.window_by_id(id) {
                Some(window) => self.focus_window(Some(&window)),
                None => tracing::warn!(%id, "Focus: no such window"),
            },
            // `Command` is `#[non_exhaustive]`: new variants may exist that this
            // version of the core doesn't handle yet.
            other => tracing::warn!(?other, "command not supported yet"),
        }
    }

    /// Gives keyboard focus to `window` and raises it, or unfocuses everything.
    ///
    /// The focused window is also marked *activated*, which the client learns
    /// from its next `configure` (apps draw focused windows differently).
    pub fn focus_window(&mut self, window: Option<&Window>) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        match window {
            Some(window) => {
                // `true`: activate this window and deactivate all others.
                self.space.raise_element(window, true);
                let surface = window.toplevel().map(|t| t.wl_surface().clone());
                keyboard.set_focus(self, surface, serial);
            }
            None => {
                for window in self.space.elements() {
                    window.set_activated(false);
                }
                keyboard.set_focus(self, None, serial);
            }
        }
        // Send the activated/deactivated states to every client that changed.
        for window in self.space.elements() {
            if let Some(toplevel) = window.toplevel() {
                toplevel.send_pending_configure();
            }
        }
        self.queue_redraw();
    }
}

/// Starts a program connected to Proxima.
///
/// Children get `WAYLAND_DISPLAY` pointing at our socket, so they open inside
/// Proxima instead of the host desktop. A small thread waits for each child so
/// finished programs don't linger as zombie processes. M2 replaces this with
/// proper session handling (setsid, D-Bus activation environment).
fn spawn(cmd: &[String], env: &[(String, String)], socket_name: &OsStr) {
    let Some((program, args)) = cmd.split_first() else {
        tracing::warn!("Spawn: empty command");
        return;
    };
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env("WAYLAND_DISPLAY", socket_name)
        .stdin(Stdio::null());

    match command.spawn() {
        Ok(mut child) => {
            tracing::info!(?cmd, pid = child.id(), "spawned");
            let reaper = std::thread::Builder::new()
                .name("proxima-reaper".into())
                .spawn(move || child.wait());
            if let Err(err) = reaper {
                tracing::warn!(%err, "failed to start a reaper thread");
            }
        }
        Err(err) => tracing::warn!(?cmd, %err, "failed to spawn"),
    }
}
