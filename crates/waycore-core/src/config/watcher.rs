//! Watch configuration paths, including folders created after startup.

use std::path::{Path, PathBuf};

/// Keeps a file watch alive; dropping it stops watching.
pub struct ConfigWatcher {
    _watcher: notify::RecommendedWatcher,
    /// The folder actually watched.
    watched: PathBuf,
}

impl ConfigWatcher {
    /// The folder being watched: the config file's own folder, or, while
    /// that doesn't exist yet, the nearest folder above it that does.
    pub fn watched_dir(&self) -> &Path {
        &self.watched
    }
}

/// What a [`watch`] noticed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEvent {
    /// The config file was written, created or replaced: reload it.
    Changed,
    /// A folder on the way to the config file appeared, or the config
    /// folder went away: call [`watch`] again so it watches the right
    /// folder, then reload if the file now exists (it may have been created
    /// before the new watch started).
    Rearm,
}

/// Calls `on_event` (on a background thread) when the config file changes,
/// or when the watch needs to be set up again.
///
/// Watches the *folder*, not the file: editors often save by writing a new
/// file and renaming it over the old one, which a watch on the old file would
/// miss. Expect several `Changed` calls per save; debounce on the receiving
/// side.
///
/// **A folder that doesn't exist yet.** With no `~/.config/waydesk/` at
/// startup, this watches the nearest folder above it that exists (say
/// `~/.config/`), and reports [`WatchEvent::Rearm`] when the next folder on
/// the way down appears. The caller then calls `watch` again, which moves the
/// watch one or more levels closer. (The watch can't move itself: adding a
/// watch from inside notify's callback deadlocks on Linux.)
pub fn watch(path: &Path, on_event: impl Fn(WatchEvent) + Send + 'static) -> notify::Result<ConfigWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher as _};

    // `Path::new("config.toml").parent()` is `Some("")`, meaning "here".
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let watched = dir
        .ancestors()
        .find(|a| !a.as_os_str().is_empty() && a.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let direct = watched == dir;
    // While watching an ancestor: the name of the next folder down.
    let next = (!direct)
        .then(|| {
            dir.strip_prefix(&watched)
                .ok()?
                .components()
                .next()
                .map(|c| c.as_os_str().to_os_string())
        })
        .flatten();
    let name = path.file_name().map(|n| n.to_os_string());
    let dir_for_events = dir.clone();

    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        let named = |n: &Option<std::ffi::OsString>| {
            event
                .paths
                .iter()
                .any(|p| p.file_name().map(|f| f.to_os_string()) == *n)
        };
        let appeared = matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_));
        if direct {
            if appeared && named(&name) {
                on_event(WatchEvent::Changed);
            } else if matches!(event.kind, EventKind::Remove(_)) && event.paths.contains(&dir_for_events) {
                // The config folder itself was deleted; its watch is gone.
                on_event(WatchEvent::Rearm);
            }
        } else if appeared && named(&next) {
            on_event(WatchEvent::Rearm);
        }
    })?;
    watcher.watch(&watched, RecursiveMode::NonRecursive)?;
    Ok(ConfigWatcher {
        _watcher: watcher,
        watched,
    })
}
