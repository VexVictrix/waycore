//! Event-loop housekeeping and shutdown.

use crate::Waycore;

impl Waycore {
    /// Asks the event loop to stop after the current iteration.
    pub fn quit(&self) {
        tracing::info!("quitting");
        self.loop_signal.stop();
    }

    /// Notes that the screen needs repainting. Cheap; call it freely.
    ///
    /// The actual frame is scheduled once per event-loop iteration (see
    /// [`Waycore::on_loop_iteration`]), so many changes in one iteration still
    /// cost one frame.
    pub fn queue_redraw(&mut self) {
        self.needs_redraw = true;
    }

    /// Runs after every batch of events, before the event loop sleeps again.
    pub fn on_loop_iteration(&mut self) {
        // Commands can cause events, and plugins react to events with more
        // commands. A few rounds settle that; a plugin ping-ponging forever
        // just continues next iteration instead of freezing the loop.
        for _ in 0..4 {
            self.apply_pending_commands();
            if !self.plugins.has_events() {
                break;
            }
            self.dispatch_plugin_events();
        }
        if !self.killed_clients.is_empty() {
            // We're not inside a dispatch here (this runs after all event
            // sources), so the display isn't borrowed elsewhere.
            let display = self.display.clone();
            for client in std::mem::take(&mut self.killed_clients) {
                // Runs the killed client's destructors (toplevel_destroyed, ...).
                let _ = display
                    .borrow_mut()
                    .backend()
                    .dispatch_single_client(self, client);
            }
        }
        self.space.refresh();
        self.popups.cleanup();
        self.refresh_layers();
        self.sync_foreign_toplevels();
        self.refresh_decorations();
        if std::mem::take(&mut self.needs_redraw) {
            self.schedule_render();
        }
        if let Err(err) = self.display_handle.flush_clients() {
            tracing::warn!(?err, "failed to flush clients");
        }
    }
}
