//! XWayland: running X11 apps (DESIGN.md M5).
//!
//! **Xwayland** is an X server that is itself a Wayland client of Waycore.
//! X11 apps connect to it through `DISPLAY` (e.g. `:1`); it shows their
//! windows as Wayland surfaces. Being an X server, it still needs an X11
//! *window manager* to decide where windows go and who has focus. Smithay's
//! [`X11Wm`] is that window manager; it calls the [`XwmHandler`] methods
//! below, which hand X11 windows to the same plugins and code paths as
//! Wayland windows (same `WindowId`s, same WM plugin, same decorations).
//!
//! Two kinds of X11 window:
//! - **Managed** windows (normal app windows) go through the WM plugin, get
//!   focus and decorations, and appear in `waycorectl windows`.
//! - **Override-redirect** windows (menus, tooltips, drag icons) place
//!   themselves; we only draw them on top. They get no `WindowId`.
//!
//! **Clipboard.** X11 and Wayland each have a clipboard; `X11Wm` bridges
//! them. The PRIMARY selection (middle-click paste) is bridged only when
//! `clipboard.primary_selection = true` (decision 11).
//!
//! **Startup.** Xwayland starts with Waycore (Smithay creates the X11
//! sockets and the server together, so it can't wait for the first X11
//! client), unless `[xwayland] enabled = false`. If it dies, it is
//! restarted a few times.

use std::{
    os::{fd::AsFd, unix::io::OwnedFd},
    process::Stdio,
    rc::Rc,
    time::Duration,
};

use smithay::{
    desktop::Window,
    reexports::{
        calloop::{
            Interest, Mode, PostAction,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        x11rb::{
            self,
            connection::Connection,
            protocol::{
                Event as X11Event,
                xfixes::{ConnectionExt as _, SelectionEventMask},
                xproto::{AtomEnum, ConnectionExt as _},
            },
        },
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        selection::{
            SelectionTarget,
            data_device::{
                clear_data_device_selection, current_data_device_selection_userdata,
                request_data_device_client_selection, set_data_device_selection,
            },
            primary_selection::{
                clear_primary_selection, current_primary_selection_userdata,
                request_primary_client_selection, set_primary_selection,
            },
        },
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
        xwm::{Reorder, ResizeEdge as X11ResizeEdge, XwmId},
    },
};
use waycore_api::{Event, WindowRequest};

use crate::{
    Waycore,
    compositor::windows::{WindowMeta, window_id},
    input::focus::KeyboardFocusTarget,
};

/// How often a crashed Xwayland is started again before giving up.
const MAX_RESTARTS: u32 = 3;

/// Marks override-redirect windows (menus, tooltips) in their user data.
struct OverrideRedirect;

fn is_override_redirect(window: &Window) -> bool {
    window.user_data().get::<OverrideRedirect>().is_some()
}

/// Runs `f` with SIGTERM, SIGINT and SIGHUP unblocked on this thread, so a
/// child process started in `f` doesn't inherit them blocked. (A signal that
/// arrives in this short window gets its default action.)
fn with_signals_unblocked<R>(f: impl FnOnce() -> R) -> R {
    // SAFETY: plain sigset manipulation on stack values; pthread_sigmask only
    // affects the calling thread.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, signal);
        }
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, &mut old);
        let result = f();
        libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        result
    }
}

impl XWaylandShellHandler for Waycore {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }
}

impl Waycore {
    /// Starts Xwayland (if enabled). Autostart programs run once it is
    /// ready (or failed), so X11 programs among them find `DISPLAY`.
    pub fn start_xwayland(&mut self) {
        if !self.config.xwayland.enabled {
            tracing::info!("Xwayland disabled in config");
            self.xwayland_settled();
            return;
        }
        // Smithay starts Xwayland itself, and a child inherits the signals
        // Waycore blocks (main.rs); Xwayland then couldn't be stopped with
        // SIGTERM. Unblock them on this thread just while it starts.
        let spawned = with_signals_unblocked(|| {
            XWayland::spawn(
                &self.display_handle,
                None,
                std::iter::empty::<(String, String)>(),
                std::iter::empty::<String>(),
                true,
                Stdio::null(),
                Stdio::null(),
                |_| (),
            )
        });
        let (xwayland, client) = match spawned {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(%err, "couldn't start Xwayland (is it installed?); X11 apps won't run");
                self.xwayland_settled();
                return;
            }
        };
        let result = self
            .loop_handle
            .insert_source(xwayland, move |event, _, state| match event {
                XWaylandEvent::Ready {
                    x11_socket,
                    display_number,
                } => {
                    match X11Wm::start_wm(
                        state.loop_handle.clone(),
                        &state.display_handle,
                        x11_socket,
                        client.clone(),
                    ) {
                        Ok(mut wm) => {
                            let frame = state.cursor.frame(Duration::ZERO);
                            let (w, h) = frame.size;
                            let hot = frame.hotspot;
                            if let Err(err) = wm.set_cursor(
                                &frame.pixels,
                                Size::from((w, h)),
                                Point::from((hot.x as u16, hot.y as u16)),
                            ) {
                                tracing::debug!(?err, "couldn't set the X11 cursor");
                            }
                            if let Err(err) = state.watch_x11_primary(display_number) {
                                tracing::warn!(?err, "couldn't monitor X11 PRIMARY selection");
                            }
                            state.xwm = Some(wm);
                            state.xdisplay = Some(display_number);
                            state.session_env.add("DISPLAY", &format!(":{display_number}"));
                            let nested = state.backend.is_nested();
                            state.session_env.export(nested);
                            tracing::info!(display = format!(":{display_number}"), "Xwayland ready");
                        }
                        Err(err) => tracing::error!(%err, "couldn't start the X11 window manager"),
                    }
                    state.xwayland_settled();
                }
                XWaylandEvent::Error => {
                    tracing::warn!("Xwayland exited during startup; X11 apps won't run");
                    state.xwayland_settled();
                }
            });
        if let Err(err) = result {
            tracing::error!(%err.error, "couldn't register Xwayland");
            self.xwayland_settled();
            return;
        }
        // If Xwayland hangs, don't hold autostart back forever.
        let _ =
            self.loop_handle
                .insert_source(Timer::from_duration(Duration::from_secs(5)), |_, _, state| {
                    state.xwayland_settled();
                    TimeoutAction::Drop
                });
    }

    /// Xwayland is ready, failed or disabled: run autostart (once).
    fn xwayland_settled(&mut self) {
        if !std::mem::replace(&mut self.autostart_done, true) {
            self.run_autostart();
        }
    }

    fn x11_window(&self, x11: &X11Surface) -> Option<Window> {
        self.window_for_x11(x11)
    }

    /// An X11 window went away (unmapped or destroyed).
    fn forget_x11_window(&mut self, x11: &X11Surface) {
        let Some(window) = self.x11_window(x11) else {
            return;
        };
        let was_focused = self.focused_window().as_ref() == Some(&window);
        self.space.unmap_elem(&window);
        self.minimized.retain(|(w, _)| w != &window);
        if let Some(id) = window_id(&window)
            && self.windows.remove(&id).is_some()
        {
            tracing::info!(%id, "X11 window closed");
            self.plugins.queue_event(Event::WindowClosed { id });
        }
        if was_focused {
            let top = self
                .space
                .elements()
                .rev()
                .find(|w| window_id(w).is_some())
                .cloned();
            self.focus_window(top.as_ref());
        }
        self.rearrange();
        self.queue_redraw();
    }

    /// XFixes reports ownership changes, including selections exchanged solely
    /// between X11 apps (which never pass through the Wayland bridge).
    fn watch_x11_primary(&mut self, display_number: u32) -> anyhow::Result<()> {
        let (conn, screen) = x11rb::connect(Some(&format!(":{display_number}")))?;
        let root = conn.setup().roots[screen].root;
        conn.xfixes_query_version(1, 0)?.reply()?;
        conn.xfixes_select_selection_input(
            root,
            AtomEnum::PRIMARY.into(),
            SelectionEventMask::SET_SELECTION_OWNER,
        )?;
        if !self.primary_selection_enabled {
            conn.set_selection_owner(x11rb::NONE, AtomEnum::PRIMARY.into(), x11rb::CURRENT_TIME)?;
        }
        conn.flush()?;
        let fd = conn.stream().as_fd().try_clone_to_owned()?;
        let conn = Rc::new(conn);
        self.x11_primary_connection = Some(conn.clone());
        self.loop_handle
            .insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                move |_, _, state| {
                    loop {
                        match conn.poll_for_event() {
                            Ok(Some(X11Event::XfixesSelectionNotify(event)))
                                if !state.primary_selection_enabled && event.owner != x11rb::NONE =>
                            {
                                // The event's selection timestamp prevents an older event
                                // from clearing a newer owner's selection by mistake.
                                if let Err(err) = conn
                                    .set_selection_owner(
                                        x11rb::NONE,
                                        AtomEnum::PRIMARY.into(),
                                        event.selection_timestamp,
                                    )
                                    .and_then(|_| conn.flush())
                                {
                                    tracing::warn!(?err, "couldn't clear X11 PRIMARY");
                                }
                            }
                            Ok(Some(_)) => {}
                            Ok(None) => break,
                            Err(err) => {
                                tracing::debug!(?err, "X11 PRIMARY watcher disconnected");
                                return Ok(PostAction::Remove);
                            }
                        }
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|err| anyhow::anyhow!("couldn't register X11 PRIMARY watcher: {err}"))?;
        Ok(())
    }

    pub(crate) fn clear_x11_primary(&self) {
        if let Some(conn) = &self.x11_primary_connection
            && let Err(err) = conn
                .set_selection_owner(x11rb::NONE, AtomEnum::PRIMARY.into(), x11rb::CURRENT_TIME)
                .and_then(|_| conn.flush())
        {
            tracing::warn!(?err, "couldn't clear X11 PRIMARY");
        }
    }

    /// Whether X11 apps may see this selection (PRIMARY only when enabled).
    fn bridge(&self, selection: SelectionTarget) -> bool {
        match selection {
            SelectionTarget::Clipboard => true,
            SelectionTarget::Primary => self.primary_selection_enabled,
        }
    }

    /// A Wayland app set a selection: offer it to X11 apps too.
    pub fn x11_new_selection(&mut self, target: SelectionTarget, mime_types: Option<Vec<String>>) {
        if !self.bridge(target) {
            return;
        }
        if let Some(xwm) = self.xwm.as_mut()
            && let Err(err) = xwm.new_selection(target, mime_types)
        {
            tracing::warn!(?err, ?target, "couldn't hand the selection to X11");
        }
    }

    /// A Wayland app pastes something an X11 app copied.
    pub fn x11_send_selection(&mut self, target: SelectionTarget, mime_type: String, fd: OwnedFd) {
        if let Some(xwm) = self.xwm.as_mut()
            && let Err(err) = xwm.send_selection(target, mime_type, fd)
        {
            tracing::warn!(?err, ?target, "couldn't read the selection from X11");
        }
    }
}

impl XwmHandler for Waycore {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm
            .as_mut()
            .expect("X11Wm callbacks only happen while it runs")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    /// An X11 app wants to show a window: treat it like a new Wayland window.
    fn map_window_request(&mut self, _xwm: XwmId, x11: X11Surface) {
        if let Err(err) = x11.set_mapped(true) {
            tracing::warn!(?err, "couldn't map the X11 window");
            return;
        }
        let window = Window::new_x11_window(x11);
        let id = self.next_window_id();
        window.user_data().insert_if_missing(|| id);
        self.windows.insert(id, WindowMeta::default());
        tracing::debug!(%id, "new X11 window");
        // Decide decorations first: placement needs the frame's size.
        self.apply_deco_mode(&window);
        self.map_new_window(window);
    }

    /// A menu or tooltip: shown where it asks, on top, never focused.
    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, x11: X11Surface) {
        let location = x11.geometry().loc;
        let window = Window::new_x11_window(x11);
        window.user_data().insert_if_missing(|| OverrideRedirect);
        self.space.map_element(window, location, true);
        self.queue_redraw();
    }

    fn unmapped_window(&mut self, _xwm: XwmId, x11: X11Surface) {
        if let Some(window) = self.x11_window(&x11)
            && is_override_redirect(&window)
        {
            self.space.unmap_elem(&window);
            self.queue_redraw();
        } else {
            self.forget_x11_window(&x11);
        }
        if !x11.is_override_redirect() {
            let _ = x11.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, x11: X11Surface) {
        self.forget_x11_window(&x11);
    }

    /// An X11 app asks to change its geometry. Before it's on screen, it may
    /// do as it likes; afterwards it may resize itself, but where windows
    /// go is the WM's business.
    fn configure_request(
        &mut self,
        _xwm: XwmId,
        x11: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let mut geo = x11.geometry();
        let mapped = self.x11_window(&x11).is_some();
        if !mapped {
            geo.loc.x = x.unwrap_or(geo.loc.x);
            geo.loc.y = y.unwrap_or(geo.loc.y);
        }
        if let Some(w) = w {
            geo.size.w = w as i32;
        }
        if let Some(h) = h {
            geo.size.h = h as i32;
        }
        if let Err(err) = x11.configure(geo) {
            tracing::debug!(?err, "couldn't configure the X11 window");
        }
    }

    /// The X server reports a window's real geometry. Menus move themselves;
    /// managed windows are moved only by us.
    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        x11: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        if let Some(window) = self.x11_window(&x11)
            && is_override_redirect(&window)
        {
            self.space.map_element(window, geometry.loc, true);
            self.queue_redraw();
        }
    }

    fn property_notify(
        &mut self,
        _xwm: XwmId,
        x11: X11Surface,
        _property: smithay::xwayland::xwm::WmWindowProperty,
    ) {
        if let Some(window) = self.x11_window(&x11) {
            self.check_window_ids(&window);
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, x11: X11Surface) {
        if let Some(window) = self.x11_window(&x11)
            && let Some(id) = window_id(&window)
            && self.allow_request(WindowRequest::Maximize(id))
        {
            self.set_maximized(&window, true);
        }
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, x11: X11Surface) {
        if let Some(window) = self.x11_window(&x11)
            && let Some(id) = window_id(&window)
            && self.allow_request(WindowRequest::Unmaximize(id))
        {
            self.set_maximized(&window, false);
        }
    }

    fn move_request(&mut self, _xwm: XwmId, x11: X11Surface, button: u32) {
        let Some(window) = self.x11_window(&x11) else {
            return;
        };
        let Some(id) = window_id(&window) else { return };
        let Some(location) = self.seat.get_pointer().map(|p| p.current_location()) else {
            return;
        };
        if self.allow_request(WindowRequest::Move(id)) {
            self.start_move(&window, button, location);
        }
    }

    fn resize_request(&mut self, _xwm: XwmId, x11: X11Surface, button: u32, edges: X11ResizeEdge) {
        let Some(window) = self.x11_window(&x11) else {
            return;
        };
        let Some(id) = window_id(&window) else { return };
        let Some(location) = self.seat.get_pointer().map(|p| p.current_location()) else {
            return;
        };
        if self.allow_request(WindowRequest::Resize(id)) {
            use X11ResizeEdge as E;
            let edges = waycore_api::Edges::new(
                matches!(edges, E::Top | E::TopLeft | E::TopRight),
                matches!(edges, E::Bottom | E::BottomLeft | E::BottomRight),
                matches!(edges, E::Left | E::TopLeft | E::BottomLeft),
                matches!(edges, E::Right | E::TopRight | E::BottomRight),
            );
            self.start_resize(&window, edges, button, location);
        }
    }

    /// X11 apps may read a selection only while one of them has focus, like
    /// Wayland apps.
    fn allow_selection_access(&mut self, xwm: XwmId, selection: SelectionTarget) -> bool {
        if !self.bridge(selection) {
            return false;
        }
        matches!(
            self.seat.get_keyboard().and_then(|k| k.current_focus()),
            Some(KeyboardFocusTarget::X11(x)) if x.xwm_id() == Some(xwm)
        )
    }

    /// An X11 app pastes something a Wayland app copied.
    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        let result = match selection {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&self.seat, mime_type, fd).map_err(|e| format!("{e:?}"))
            }
            SelectionTarget::Primary if self.primary_selection_enabled => {
                request_primary_client_selection(&self.seat, mime_type, fd).map_err(|e| format!("{e:?}"))
            }
            SelectionTarget::Primary => return,
        };
        if let Err(err) = result {
            tracing::warn!(?err, ?selection, "couldn't hand the Wayland selection to X11");
        }
    }

    /// An X11 app copied something: offer it to Wayland apps.
    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&self.display_handle, &self.seat, mime_types, ())
            }
            SelectionTarget::Primary if self.primary_selection_enabled => {
                set_primary_selection(&self.display_handle, &self.seat, mime_types, ())
            }
            SelectionTarget::Primary => {}
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&self.seat).is_some() {
                    clear_data_device_selection(&self.display_handle, &self.seat);
                }
            }
            SelectionTarget::Primary if self.primary_selection_enabled => {
                if current_primary_selection_userdata(&self.seat).is_some() {
                    clear_primary_selection(&self.display_handle, &self.seat);
                }
            }
            SelectionTarget::Primary => {}
        }
    }

    /// Xwayland went away (crashed). Drop its windows and start it again.
    fn disconnected(&mut self, _xwm: XwmId) {
        tracing::warn!("Xwayland disconnected");
        self.xwm = None;
        self.x11_primary_connection = None;
        self.xdisplay = None;
        let x11_windows: Vec<X11Surface> = self
            .space
            .elements()
            .filter_map(|w| w.x11_surface().cloned())
            .collect();
        for x11 in x11_windows {
            self.forget_x11_window(&x11);
        }
        // Remove leftover override-redirect windows too.
        let leftovers: Vec<Window> = self
            .space
            .elements()
            .filter(|w| w.x11_surface().is_some())
            .cloned()
            .collect();
        for window in leftovers {
            self.space.unmap_elem(&window);
        }
        if self.xwayland_restarts >= MAX_RESTARTS {
            tracing::error!("Xwayland keeps crashing; not restarting it again");
            return;
        }
        self.xwayland_restarts += 1;
        let _ =
            self.loop_handle
                .insert_source(Timer::from_duration(Duration::from_secs(1)), |_, _, state| {
                    tracing::info!("restarting Xwayland");
                    state.start_xwayland();
                    TimeoutAction::Drop
                });
    }
}
