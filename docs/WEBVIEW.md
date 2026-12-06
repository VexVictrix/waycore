# Webview shells

Use `waycore-webview` to build a desktop background and taskbar in HTML, CSS and
JavaScript. Your shell is a separate Wayland client; the compositor continues to
run its own event loop. A WebKit failure does not take the compositor down.

The optional client crate uses Wry, GTK 3, WebKitGTK 4.1 and gtk-layer-shell. The
core and its default build do not depend on a web engine. `cargo --workspace`
commands include the client crate and require its system libraries.

## Try the example

Install development packages for GTK 3, WebKitGTK 4.1 and gtk-layer-shell. For
example, Debian/Ubuntu call them `libgtk-3-dev`, `libwebkit2gtk-4.1-dev` and
`libgtk-layer-shell-dev`; Arch calls them `gtk3`, `webkit2gtk-4.1` and
`gtk-layer-shell`.

From the repository root:

```sh
resources/build-plugins.sh
cargo build -p waydesk --features webview --example web-shell
```

Start Waydesk nested on its own D-Bus session:

```sh
dbus-run-session cargo run -p waydesk -- --backend winit
```

The log prints the new display name, such as `wayland-1`. In a second terminal,
connect the shell to that display (replace the name with the logged value):

```sh
env -u WAYCORE_SOCKET WAYLAND_DISPLAY=wayland-1 target/debug/examples/web-shell
```

GTK must connect to **Waycore's** display. Launching the example directly on your
host desktop may fail if that compositor does not support layer-shell.
`WAYCORE_SOCKET` takes precedence for IPC; unset a stale value when selecting a
different `WAYLAND_DISPLAY` manually. Inside a Waycore session the environment is
already correct.

The example loads `waydesk/webview/desktop.html` behind windows and
`waydesk/webview/taskbar.html` in a 48-pixel bottom panel. The panel reserves its
height so maximized windows stop above it. It lists windows, focuses/restores
them when clicked, closes them with ×, and toggles maximization on right-click.
The W button and desktop button launch the configured terminal. The default is
`gnome-terminal`; change `[programs].terminal` in your desktop config if needed.

You can also build Waydesk with `--features webview` and launch a second instance
as `waydesk --web-shell`; this runs only the shell client and does not start
another compositor. The standalone example is useful for testing.

Use `--assets /absolute/path/to/frontend` to load your own `desktop.html` and
`taskbar.html`, or `--devtools` to enable WebKit's inspector. After editing assets,
restart the shell. To autostart the example, add its **absolute executable path**
and assets directory to the desktop's config:

```toml
[programs]
autostart = [["/absolute/path/to/web-shell", "--assets", "/absolute/path/to/frontend"]]
```

## Use in your project

Add a path dependency on `crates/waycore-webview`. Your compositor binary uses
`waycore-core`; a **second binary** hosts your frontend:

```rust,no_run
use waycore_webview::{Edge, Shell, Surface};

fn main() -> anyhow::Result<()> {
    Shell::new()
        .with_surface(
            Surface::desktop("ui/desktop.html").namespace("my-desktop"),
        )
        .with_surface(
            Surface::taskbar("ui/taskbar.html", Edge::Bottom, 48)
                .namespace("my-taskbar"),
        )
        .run()
}
```

`Shell::run` owns the main thread and GTK loop in this second process. Do not
call it inside a compositor callback or plugin. It creates the configured
surfaces on every monitor, adds them when a monitor appears, and closes them
when that monitor disappears. Each surface is a separate document. Taskbars can
use any edge; the size is height for top/bottom and width for left/right.
Desktop surfaces take no keyboard focus. Taskbars request keyboard focus when
clicked. `.transparent(true)` allows transparent page backgrounds but does not
make transparent pixels pass pointer events through to windows below.

## JavaScript API

The host injects `window.waycore` before your scripts execute:

```js
const windows = await waycore.query('windows');
const outputs = await waycore.query('outputs');
const version = await waycore.query('version');

await waycore.command({focus: windows[0].id}); // also restores a minimized window
await waycore.command({close: windows[0].id});
await waycore.command({set_state: [windows[0].id, 'toggle_maximize']});
await waycore.command('spawn_terminal');

const unsubscribe = waycore.onEvent(event => {
  // event.type is window_opened, window_closed, focus_changed, etc.
});
const stopConnectionListener = waycore.onConnection(({connected, error}) => {
  // Query a fresh snapshot after reconnection.
});
```

Queries return the contents of the IPC reply: `windows` and `outputs` return
arrays, `focused` returns a window or null, `version` returns a string, and
`plugins` returns an array of names. The IPC window list includes minimized
windows; plugin snapshots still contain only visible windows. Layer surfaces
are not ordinary windows and therefore do not appear in the taskbar.

Commands use the same JSON forms as `waycorectl send` and `waycore-api::Command`.
A successful command promise means the compositor queued it, not that an
application completed the action. IPC errors reject promises. Calls time out
after five seconds. The bridge limits pending calls and message sizes. Socket
reads run on workers and never block GTK or the compositor. The event connection
reconnects automatically; clients should query state on startup/reconnection.
Not every state change has a dedicated event yet, so the sample taskbar also
reconciles its list once a second.

## Frontend assets

Point a surface at its built HTML entry file. Its directory is the asset root;
relative JavaScript modules, CSS, fonts and images are served at
`waycore://shell/`. Put shared assets beneath that directory. Frameworks such as
React, Vue and Svelte can produce these static files; use a production build and
hash routing rather than a network dev server.

These are **trusted local shell frontends**: their JavaScript can issue Waycore
commands, including spawning programs. The host confines asset reads to that
frontend directory, rejects symlinks escaping it, prevents external navigation,
blocks new windows/downloads/frames, and serves a content security policy that
blocks network connections. Do not bundle untrusted scripts into a shell.
The bridge exposes queries and commands; subscriptions are managed by the host
and screenshot requests are available through the normal IPC tools instead.

## Checks

```sh
cargo test -p waycore-webview
node --test crates/waycore-webview/tests/bridge.cjs
cargo clippy --workspace --all-targets --all-features
cargo test --workspace --all-features
```

Native references: [Wry's GTK/Wayland embedding](https://github.com/tauri-apps/wry),
[gtk-layer-shell](https://github.com/wmww/gtk-layer-shell), and
[the Rust layer-shell API](https://docs.rs/gtk-layer-shell/0.8.2/gtk_layer_shell/trait.LayerShell.html).
