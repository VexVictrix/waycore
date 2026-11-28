//! Applying [`Command`]s, and the focus logic commands share with input.
//!
//! Commands are queued (`Proxima::commands`) by keybindings now, and by IPC
//! and plugins later. They are applied in order once per event-loop
//! iteration, never in the middle of handling another event.

use std::{os::unix::process::CommandExt as _, process::Stdio};

use proxima_plugin_api::Command;
use smithay::{desktop::Window, utils::SERIAL_COUNTER};

use crate::Proxima;

impl Proxima {
    /// Queues the `programs.autostart` commands from the config.
    pub fn run_autostart(&mut self) {
        for cmd in self.config.programs.autostart.clone() {
            self.commands.push_back(Command::Spawn { cmd, env: Vec::new() });
        }
    }

    /// Applies all queued commands, in order.
    pub fn apply_pending_commands(&mut self) {
        while let Some(command) = self.commands.pop_front() {
            self.apply_command(command);
        }
    }

    fn apply_command(&mut self, command: Command) {
        match command {
            Command::Spawn { cmd, env } => spawn(&cmd, &env, self.session_env.vars()),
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
        // A brand-new window hasn't done its initial commit yet; it must not
        // get a configure before that. Its pending state (activated) goes out
        // with the initial configure instead (see `handle_xdg_commit`).
        for window in self.space.elements() {
            if let Some(toplevel) = window.toplevel()
                && toplevel.is_initial_configure_sent()
            {
                toplevel.send_pending_configure();
            }
        }
        self.queue_redraw();
    }
}

/// Starts a program connected to Proxima.
///
/// The child gets Proxima's own environment, plus the session variables
/// (`WAYLAND_DISPLAY` pointing at our socket, `XDG_CURRENT_DESKTOP`, ...),
/// plus the command's own `env`.
///
/// Process handling, in plain words:
/// - **setsid**: the program gets its own session, detached from whatever
///   terminal started Proxima, so Ctrl+C there doesn't kill your apps.
/// - **double fork**: we start a short-lived middle process, which starts the
///   real program and exits at once. The program is then adopted by init
///   (PID 1), which cleans it up when it exits, so it never lingers as a
///   "zombie" in our process table, and we never have to wait for it.
fn spawn(cmd: &[String], extra_env: &[(String, String)], session_env: &[(String, String)]) {
    let Some((program, args)) = cmd.split_first() else {
        tracing::warn!("Spawn: empty command");
        return;
    };
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .envs(session_env.iter().map(|(k, v)| (k, v)))
        .envs(extra_env.iter().map(|(k, v)| (k, v)))
        // A socket fd inherited from whoever started Proxima would win over
        // WAYLAND_DISPLAY in libwayland; never pass it on.
        .env_remove("WAYLAND_SOCKET")
        .stdin(Stdio::null());

    // SAFETY: the closure runs in the forked child before `exec`. It only
    // calls `fork`, `setsid` and `_exit`, which are async-signal-safe, and
    // touches no memory shared with the parent.
    unsafe {
        command.pre_exec(|| {
            match libc::fork() {
                -1 => return Err(std::io::Error::last_os_error()),
                // The middle process: exit right away; the grandchild runs on.
                0 => {}
                _ => libc::_exit(0),
            }
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    match command.spawn() {
        Ok(mut middle) => {
            // Returns almost immediately: the middle process exits right after
            // forking. Waiting collects it so it doesn't become a zombie.
            match middle.wait() {
                Ok(_) => tracing::info!(?cmd, "spawned"),
                Err(err) => tracing::warn!(?cmd, %err, "spawned, but failed to collect the helper process"),
            }
        }
        Err(err) => tracing::warn!(?cmd, %err, "failed to spawn"),
    }
}
