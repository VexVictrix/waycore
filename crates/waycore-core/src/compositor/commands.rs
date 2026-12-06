//! Applying [`Command`]s, and the focus logic commands share with input.
//!
//! Commands are queued (`Waycore::commands`) by plugins (keybindings
//! included) and IPC clients. They are applied in order once per event-loop
//! iteration, never in the middle of handling another event. A command for a
//! window that's gone is logged and skipped.

use std::{os::unix::process::CommandExt as _, process::Stdio};

use smithay::{
    desktop::Window,
    input::pointer::{Focus, GrabStartData},
    reexports::wayland_server::{Resource, backend::DisconnectReason},
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER},
};
use waycore_api::{Command, Edges, WindowStateChange};

use crate::{
    Waycore,
    input::grabs::{MoveSurfaceGrab, ResizeSurfaceGrab},
};

impl Waycore {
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
        // Commands that name a window: find it first, or skip with a warning.
        let window = |state: &Self, id| {
            let window = state.window_by_id(id);
            if window.is_none() {
                tracing::warn!(%id, ?command, "no such window; command skipped");
            }
            window
        };
        match command {
            Command::Spawn { ref cmd, ref env } => spawn(cmd, env, self.session_env.vars()),
            Command::SpawnTerminal => spawn(&self.config.programs.terminal, &[], self.session_env.vars()),
            Command::SpawnInTerminal { mut cmd } => {
                if cmd.first().is_none_or(String::is_empty) {
                    tracing::warn!("SpawnInTerminal: empty command");
                    return;
                }
                let programs = &self.config.programs;
                if programs.terminal.first().is_none_or(String::is_empty) {
                    tracing::warn!("SpawnInTerminal: no terminal configured");
                    return;
                }
                let mut terminal = programs.terminal.clone();
                terminal.extend_from_slice(&programs.terminal_exec_args);
                terminal.append(&mut cmd);
                spawn(&terminal, &[], self.session_env.vars());
            }
            Command::Quit => self.quit(),
            Command::ReloadConfig => self.reload_config(),
            Command::Focus(id) => {
                if let Some(w) = window(self, id) {
                    self.set_minimized(&w, false);
                    self.focus_window(Some(&w));
                }
            }
            Command::Close(id) => {
                // Asks politely; the client decides when (and whether) to close.
                if let Some(w) = window(self, id) {
                    self.close_window(&w);
                }
            }
            Command::Kill(id) => {
                let Some(w) = window(self, id) else { return };
                if w.x11_surface().is_some() {
                    // Its Wayland client is Xwayland itself; disconnecting it
                    // would kill every X11 app. Ask politely instead.
                    tracing::warn!(%id, "can't kill a single X11 app yet; asking it to close");
                    self.close_window(&w);
                    return;
                }
                let client = w.toplevel().and_then(|t| t.wl_surface().client());
                if let Some(client) = client {
                    tracing::info!(%id, "killing the window's client");
                    self.display_handle
                        .backend_handle()
                        .kill_client(client.id(), DisconnectReason::ConnectionClosed);
                    self.killed_clients.push(client.id());
                }
            }
            Command::SetGeometry(id, frame) => {
                if let Some(w) = window(self, id) {
                    self.set_frame(&w, frame);
                }
            }
            Command::Move(id, to) => {
                if let Some(w) = window(self, id) {
                    let insets = self.insets(&w);
                    self.space
                        .map_element(w, (to.x + insets.left, to.y + insets.top), false);
                    self.queue_redraw();
                }
            }
            Command::Raise(id) => {
                if let Some(w) = window(self, id) {
                    self.space.raise_element(&w, false);
                    self.queue_redraw();
                }
            }
            Command::SetState(id, change) => {
                if let Some(w) = window(self, id) {
                    if matches!(
                        change,
                        WindowStateChange::Minimize | WindowStateChange::Unminimize
                    ) {
                        self.set_minimized(&w, matches!(change, WindowStateChange::Minimize));
                        return;
                    }
                    let maximized = self.windows.get(&id).is_some_and(|m| m.maximized);
                    let want = match change {
                        WindowStateChange::Maximize => true,
                        WindowStateChange::Unmaximize => false,
                        WindowStateChange::ToggleMaximize => !maximized,
                        other => {
                            tracing::warn!(?other, "window state change not supported yet");
                            return;
                        }
                    };
                    self.set_maximized(&w, want);
                }
            }
            Command::SetOutputConfig(id, config) => self.set_output_config(id, config),
            Command::BeginInteractiveMove(id) => match (window(self, id), self.pointer_press) {
                (Some(w), Some((button, location))) => self.start_move(&w, button, location),
                (Some(_), None) => tracing::debug!(%id, "interactive move needs a held pointer button"),
                _ => {}
            },
            Command::BeginInteractiveResize(id, edges) => match (window(self, id), self.pointer_press) {
                (Some(w), Some((button, location))) => self.start_resize(&w, edges, button, location),
                (Some(_), None) => tracing::debug!(%id, "interactive resize needs a held pointer button"),
                _ => {}
            },
            // `Command` is `#[non_exhaustive]`: new variants may exist that this
            // version of the core doesn't handle yet.
            other => tracing::warn!(?other, "command not supported yet"),
        }
    }

    /// Hide a window without destroying it, or restore its previous position.
    pub fn set_minimized(&mut self, window: &Window, minimized: bool) {
        if minimized {
            let Some(location) = self.space.element_location(window) else {
                return;
            };
            let focused = self.focused_window().as_ref() == Some(window);
            window.set_activated(false);
            if let Some(toplevel) = window.toplevel() {
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
            self.space.unmap_elem(window);
            self.minimized.push((window.clone(), location));
            if focused {
                let top = self
                    .space
                    .elements()
                    .rev()
                    .find(|w| crate::compositor::windows::window_id(w).is_some())
                    .cloned();
                self.focus_window(top.as_ref());
            }
        } else if let Some(index) = self.minimized.iter().position(|(w, _)| w == window) {
            let (window, location) = self.minimized.remove(index);
            self.space.map_element(window, location, false);
        } else {
            return;
        }
        self.rearrange();
        self.queue_redraw();
    }

    /// Starts dragging `window` with the held `button`.
    pub fn start_move(&mut self, window: &Window, button: u32, location: Point<f64, Logical>) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(initial_window_location) = self.space.element_location(window) else {
            return;
        };
        let grab = MoveSurfaceGrab {
            start_data: GrabStartData {
                focus: None,
                button,
                location,
            },
            window: window.clone(),
            initial_window_location,
        };
        pointer.set_grab(self, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
    }

    /// Starts resizing `window` from `edges` with the held `button`.
    pub fn start_resize(
        &mut self,
        window: &Window,
        edges: Edges,
        button: u32,
        location: Point<f64, Logical>,
    ) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let Some(loc) = self.space.element_location(window) else {
            return;
        };
        let start_data = GrabStartData {
            focus: None,
            button,
            location,
        };
        let rect = Rectangle::new(loc, window.geometry().size);
        let grab = ResizeSurfaceGrab::start(start_data, window.clone(), edges.into(), rect);
        pointer.set_grab(self, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
    }

    /// Gives keyboard focus to `window` and raises it, or unfocuses everything.
    ///
    /// The focused window is also marked *activated*, which the client learns
    /// from its next `configure` (apps draw focused windows differently).
    pub fn focus_window(&mut self, window: Option<&Window>) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        // Override-redirect X11 windows (menus) never take focus.
        if window.is_some_and(|w| crate::compositor::windows::window_id(w).is_none()) {
            return;
        }
        // A launcher (an exclusive layer surface) keeps the keyboard until it
        // closes; a clicked window is only raised meanwhile.
        if self.exclusive_layer().is_some() {
            if let Some(window) = window {
                self.space.raise_element(window, false);
                self.queue_redraw();
            }
            return;
        }
        self.layer_focus = None;
        let serial = SERIAL_COUNTER.next_serial();
        match window {
            Some(window) => {
                // `true`: activate this window and deactivate all others.
                self.space.raise_element(window, true);
                let target = self.focus_target(window);
                keyboard.set_focus(self, target, serial);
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

/// Starts a program connected to Waycore.
///
/// The child gets Waycore's own environment, plus the session variables
/// (`WAYLAND_DISPLAY` pointing at our socket, `XDG_CURRENT_DESKTOP`, ...),
/// plus the command's own `env`.
///
/// Process handling, in plain words:
/// - **setsid**: the program gets its own session, detached from whatever
///   terminal started Waycore, so Ctrl+C there doesn't kill your apps.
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
    // Without our Xwayland (disabled, or not up yet), a DISPLAY inherited
    // from the host desktop would send X11 apps there instead.
    let has_display = session_env.iter().chain(extra_env).any(|(k, _)| k == "DISPLAY");
    if !has_display {
        command.env_remove("DISPLAY");
    }
    command
        .args(args)
        .envs(session_env.iter().map(|(k, v)| (k, v)))
        .envs(extra_env.iter().map(|(k, v)| (k, v)))
        // A socket fd inherited from whoever started Waycore would win over
        // WAYLAND_DISPLAY in libwayland; never pass it on.
        .env_remove("WAYLAND_SOCKET")
        .stdin(Stdio::null());

    // SAFETY: the closure runs in the forked child before `exec`. It only
    // calls `sigprocmask`, `fork`, `setsid` and `_exit`, which are
    // async-signal-safe, and touches no memory shared with the parent.
    unsafe {
        command.pre_exec(|| {
            // Waycore blocks SIGTERM/SIGINT/SIGHUP to receive them through
            // the event loop; children inherit the mask, so unblock them all
            // again or the app couldn't be stopped with a signal.
            let mut empty: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut empty);
            libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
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
