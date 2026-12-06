# Waycore — Design Document & Implementation Plan

*Renamed from Proxima on Dec 4, 2026. Waycore is meant as a foundation for desktop environments; Waydesk (on purple-gfx) is the first.*

Nov 27, 2026 · Jaden Martin

> Exported from the [live design doc](https://claude.ai/artifact/PSEeppiDwTQg9Gr5hErvLk), which has the diagrams. If the two disagree, update this file.

Waycore is a modular, permissive Wayland compositor written in Rust on Smithay. Its core stays small; the shell, window management and decorations are plugins on a public API. The MVP boots into a terminal (gnome-terminal) inside a working D-Bus session, from which any other app can be launched.

## 1. Wayland primer

On Wayland, the compositor *is* the display server: it owns the screen, owns the input devices, and decides where every window goes. Under X11 those were three separate programs (X server, window manager, compositor); Waycore will be all three in one process.

### Who talks to whom

- **Apps (clients)** never touch the screen. They draw their own pixels into a buffer and hand it to the compositor.
- **The compositor** combines ("composites") all client buffers into one image per monitor and sends it to the GPU for display. It also reads keyboard and mouse input and forwards each event to the one client that should receive it.
- **The kernel** provides the hardware: DRM/KMS for display output, evdev for input devices. The compositor uses libraries on top of these (libinput for input, GBM/EGL for GPU buffers, libseat or logind for permission to use the devices).

### The protocol, in five ideas

1. **Socket.** The compositor listens on a Unix socket, usually `$XDG_RUNTIME_DIR/wayland-1`. Clients find it through the `WAYLAND_DISPLAY` environment variable.
2. **Objects, requests, events.** Everything is an object with an interface (`wl_surface`, `xdg_toplevel`, `wl_pointer`). Clients send *requests* to objects ("attach this buffer"); the compositor sends *events* back ("the pointer entered you at 10,20"). Interfaces are defined in XML files; Smithay generates Rust types from them.
3. **Globals.** On connect, the client asks `wl_registry` what the compositor supports. Each supported protocol is advertised as a *global*. If Waycore doesn't advertise a protocol, apps simply can't use that feature — this is the main lever for "permissive vs locked down".
4. **Surfaces, buffers, commit.** A `wl_surface` is a rectangle of pixels with no meaning yet. The client attaches a buffer (shared memory via `wl_shm`, or a GPU buffer via `linux-dmabuf`), marks damage, then calls `commit`. State is double-buffered: nothing changes until commit, so frames are never half-drawn.
5. **Roles.** A surface becomes something by getting a role: an app window (`xdg_toplevel`), a menu (`xdg_popup`), a child piece (`wl_subsurface`), a cursor, or a panel (`zwlr_layer_surface_v1`). Window management is mostly reacting to roles.

### One frame, start to finish

1. The client draws into a buffer, attaches it to its surface and commits.
2. Waycore's Smithay handlers record the new state; the surface is marked damaged.
3. When the monitor is ready for a new frame (vblank), Waycore renders all visible surfaces with OpenGL ES into a GPU buffer.
4. That buffer is handed to KMS with a *page flip*; the monitor shows it at the next refresh.
5. Waycore sends a `wl_surface.frame` callback so the client knows it may draw the next frame. This throttles apps to the refresh rate.

Input runs the other way: kernel evdev → libinput → Waycore decides focus → `wl_keyboard` / `wl_pointer` events to one client. Clients cannot see or inject input into each other unless the compositor offers a protocol that allows it — Wayland's security model lives entirely in the compositor's choices.

*Diagram: frame and input pipeline · one compositor between apps and hardware. See the [live design doc](https://claude.ai/artifact/PSEeppiDwTQg9Gr5hErvLk).*

Everything an app shows passes through Waycore on the way down; everything you type passes through Waycore on the way up.

## 2. Goals, non-goals, principles

The MVP is done when Waycore, started from a login manager or a TTY, opens gnome-terminal and every app launched from that terminal works: native Wayland apps, GTK/Qt apps that need D-Bus, and (stretch) X11 apps through XWayland.

### MVP goals

- Run nested in a window (for development) and on real hardware (DRM/KMS, multiple monitors).
- A working D-Bus session so gnome-terminal, Nautilus, Firefox and Settings-style apps launch.
- Floating windows with focus, move, resize, close, and basic server-side decorations.
- Keybindings (launch terminal, close window, quit) from a config file.
- A first, internal plugin API that the built-in window manager, decorations and keybinds already use.
- An IPC socket that exposes the same commands to external scripts.

### Non-goals for the MVP

- Animations, blur, rounded corners, effects.
- Tiling layouts (they arrive later as plugins).
- A stable, versioned plugin ABI or third-party plugin loading (v0 is internal; see section 5).
- Screen sharing, HDR, VRR, fractional scaling, touch and tablet input.

### Design principles

1. **Mechanism in the core, policy in plugins.** The core knows *how* to place a window; a plugin decides *where*. Every built-in behaviour ships as a plugin using the public API, so the API is never second-class.
2. **Everything is a command.** Keybindings, IPC, D-Bus, and plugins all trigger the same `Command` enum. One feature added to the enum is instantly scriptable from every entry point.
3. **Permissive by default.** Waycore advertises powerful protocols (layer-shell, screencopy, foreign-toplevel, virtual keyboard/pointer, data-control) to all clients, so third-party tools like Waybar, grim, wl-clipboard and wtype just work. A permissions plugin can tighten this later.
4. **Nothing crashes the session.** A failing plugin is disabled and logged, never fatal. A misbehaving client is disconnected, never fatal.
5. **Lean on Smithay.** Use Smithay's helpers (`desktop::Space`, `Window`, `PopupManager`, damage tracking) instead of re-writing them; diverge only where plugins need a hook.

## 3. Architecture at a glance

Waycore is one single-threaded process with four layers: backends talk to hardware, the core speaks Wayland and owns all state, the plugin host decides policy, and API surfaces expose the same commands to the outside.

- **Backends** — `winit` runs Waycore as a window inside your current desktop (fast iteration, no reboot). `udev` runs it on real hardware: DRM/KMS for monitors, libinput for devices, libseat for permission.
- **Core** — the calloop event loop, the `Waycore` state struct, Smithay protocol handlers, the window model, input routing and rendering. The core never decides *where* a window goes or *what* a key does; it asks the plugin host.
- **Plugin host** — holds *role slots* (exactly one window manager, one decorator) and any number of *observers* and *input filters*. Plugins see windows as stable `WindowId`s and change the world only by issuing `Command`s.
- **API surfaces** — the IPC socket (`waycorectl`, scripts), a D-Bus service, and Wayland protocols for shell clients (bars, docks, launchers, wallpapers). All three map onto the same `Command` and `Event` types the plugins use.

*Diagram: Waycore architecture · API surfaces, core, plugin host, backends. See the [live design doc](https://claude.ai/artifact/PSEeppiDwTQg9Gr5hErvLk).*

Outside callers reach the core through three API surfaces; the core consults the plugin host for every policy decision and drives hardware through a backend.

## 4. Core compositor internals

The core follows the pattern Smithay's own sample compositor, anvil, uses: one state struct, one calloop event loop, and a set of Smithay "handler" traits implemented on that struct. Smithay's last crates.io release is 0.7.0 (24 June 2025); active compositors such as niri and COSMIC track the git `master` branch, and we should pin a git revision too (open decision 4).

### How Smithay is organized

Smithay is a toolkit, not a framework. For each protocol it gives you a `*State` object that creates the global and a `*Handler` trait you implement to react to client requests. A `delegate_*!` macro wires the generated protocol dispatch to your handler. Example: `CompositorState` + `impl CompositorHandler for Waycore` + `delegate_compositor!(Waycore)`.

Cargo features select the pieces: `wayland_frontend` (protocol server), `desktop` (`Space`, `Window`, `PopupManager`), `backend_winit`, `backend_drm`, `backend_gbm`, `backend_libinput`, `backend_udev`, `backend_session_libseat`, `renderer_gl` and `xwayland`. System libraries needed: libwayland, libxkbcommon, libudev, libinput, libgbm, libseat, libEGL, libpixman, libdisplay-info, and Xwayland.

### The event loop

A compositor is a reactor: it sleeps until a file descriptor is ready, handles it, renders if something changed, and sleeps again. Smithay uses **calloop**, where every event source (the Wayland socket, each client connection, libinput, DRM vblank events, timers, the IPC socket) is registered with a callback that receives `&mut Waycore`. Because everything runs on one thread with exclusive access to the state, there are no locks.

```rust
fn main() -> anyhow::Result<()> {
    let mut event_loop: EventLoop<'static, Waycore> = EventLoop::try_new()?;
    let display: Display<Waycore> = Display::new()?;
    let mut state = Waycore::new(&mut event_loop, display)?; // creates all globals

    backend::init(&mut event_loop, &mut state)?;  // winit or udev, chosen at startup
    session::export_environment(&state)?;         // WAYLAND_DISPLAY -> D-Bus + systemd (section 8)
    state.run_autostart();                        // spawns the terminal

    event_loop.run(None, &mut state, |state| {
        state.plugins.flush_events(state);        // deliver queued events to plugins
        state.apply_pending_commands();           // commands plugins/IPC issued
        state.space.refresh();
        state.popups.cleanup();
        let _ = state.display_handle.flush_clients(); // send buffered events to clients
    })?;
    Ok(())
}
```

The Wayland socket is a `ListeningSocketSource::new_auto()` (picks the first free `wayland-N`). Each accepted connection is inserted with `display_handle.insert_client(stream, Arc::new(ClientState::default()))`. The `Display` itself is registered as a `Generic` fd source whose callback calls `display.dispatch_clients(state)`, which runs our handler methods.

### The state struct

```rust
pub struct Waycore {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, Waycore>,
    pub loop_signal: LoopSignal,          // used by Command::Quit

    // One Smithay state object per advertised global
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: XdgDecorationState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Waycore>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub xdg_activation_state: XdgActivationState,

    // Desktop model
    pub seat: Seat<Waycore>,
    pub space: Space<Window>,             // windows placed in one global coordinate plane
    pub popups: PopupManager,
    pub windows: WindowRegistry,          // WindowId -> metadata the API exposes

    // Waycore-specific
    pub backend: Backend,                 // enum { Winit(WinitData), Udev(UdevData) }
    pub plugins: PluginHost,
    pub commands: VecDeque<Command>,
    pub config: Config,
}
```

### Handlers the MVP implements

| Handler trait | Called when | What Waycore does |
| --- | --- | --- |
| `CompositorHandler` | a surface commits | import the buffer (`on_commit_buffer_handler`), map new windows, handle popup and layer commits |
| `XdgShellHandler` | a window or popup is created, asks to move/resize/maximize | create `Window`, ask the WM plugin for a placement, send the first `configure` |
| `ShmHandler`, `BufferHandler`, `DmabufHandler` | clients share buffers | accept shm pools; validate dmabufs against the renderer |
| `SeatHandler` | focus or cursor image changes | track cursor surface; tell plugins about focus changes |
| `SelectionHandler`, `DataDeviceHandler`, `PrimarySelectionHandler` | copy, paste, drag-and-drop | mostly Smithay defaults |
| `OutputHandler` | a client binds `wl_output` | nothing special |
| `XdgDecorationHandler` | a client asks for client- or server-side decorations | ask the decorator plugin (section 7) |
| `XdgActivationHandler` | an app hands focus to a window it opened | validate token, focus the new window |
| `WlrLayerShellHandler` | a bar or wallpaper appears | place it on its output's layer map, recompute usable area |

### Windows and coordinates

Smithay's `Space<Window>` stores every mapped window at a position in one global "logical" coordinate plane; each monitor (`Output`) is also mapped into that plane. `space.element_under(point)` does hit-testing; `space.map_element(window, loc, activate)` places a window. Waycore wraps this in a `WindowRegistry` that assigns each window a stable `WindowId(u64)` plus metadata (app\_id, title, decoration mode, owning plugin data). Plugins and IPC only ever see `WindowId`s, never Smithay types, so the public API stays stable when Smithay changes.

**Configure handshake.** A client never resizes itself. The compositor sends `xdg_toplevel.configure(width, height, states)` (states: activated, maximized, fullscreen, resizing, tiled…), the client redraws at that size, acks, and commits. Until that commit lands, the old size is on screen. Window managers must expect this lag.

### Input

libinput (or winit, when nested) produces `InputEvent`s that go to one function, `process_input_event`:

1. **Keyboard.** `keyboard.input(state, keycode, key_state, serial, time, |state, mods, keysym| …)`. The closure is a filter: it runs plugin input filters and keybindings first and returns `FilterResult::Intercept(action)` to swallow the key or `Forward` to pass it to the focused client. Keymaps come from xkbcommon via `seat.add_keyboard(xkb_config, repeat_delay, repeat_rate)`.
2. **Pointer motion.** Update the cursor position, clamp to outputs, find the surface under it (`space.element_under` + `window.surface_under`), then `pointer.motion(…)` and `pointer.frame(…)`. If the point is on a decoration, the core handles it instead of the client.
3. **Buttons.** Click-to-focus: set keyboard focus and raise the window, then forward the button. Moves and resizes are *grabs*: objects implementing `PointerGrab` (`MoveSurfaceGrab`, `ResizeSurfaceGrab`) that temporarily receive all pointer events until the button is released. They start from a client request (`xdg_toplevel.move`), a decoration click, or Mod+drag (Mod is Super on hardware, Alt when nested; see M1).

Focus targets are enums (`KeyboardFocusTarget`, `PointerFocusTarget`) over Window, LayerSurface, Popup and (later) X11 surface, because Smithay's seat is generic over the focus type. *As built (M5):* keyboard focus is `KeyboardFocusTarget { Surface(WlSurface), X11(X11Surface) }` in `focus.rs`, because an X11 window needs the X server told about focus (`SetInputFocus`, `WM_TAKE_FOCUS`). Pointer focus stays a plain `WlSurface`: Xwayland reads the pointer from its Wayland surfaces.

### Rendering

Once per vblank per output, Waycore collects *render elements* in back-to-front order, lets Smithay compute which pixels changed (damage), and draws only those with the GLES renderer:

1. Layer-shell `background` and `bottom` surfaces
2. Windows from the `Space`, each with its decoration elements behind or around it
3. Layer-shell `top` and `overlay` surfaces
4. The cursor (client cursor surface, or a themed xcursor image)

A `render_elements!` macro defines one `WaycoreRenderElement` enum over the element types (surfaces, solid colours, textures for decorations and cursor). Nested, `OutputDamageTracker` renders into the winit window. On hardware, `DrmCompositor` does the same into GBM buffers and can put the cursor or a fullscreen window directly on a hardware plane. After rendering, Waycore calls `send_frame` on each visible surface so clients draw their next frame.

**No graphics API in the core.** `rendering/frame.rs` is generic over a `WaycoreRenderer` bound: any Smithay renderer that imports client buffers (`ImportAll`) and CPU images (`ImportMem`). Screenshots add `Offscreen` + `ExportMem`. Only `backend/winit.rs` and `backend/udev/` name a concrete renderer (`GlesRenderer`) and its EGL details, such as finding the render node for dmabuf feedback. The rest of the core reaches the renderer only through `Backend` methods (`import_dmabuf`). A Pixman fallback or a wgpu renderer (decision 9) is then a backend change. Clients are unaffected either way: they hand over finished buffers, whatever they draw with.

### Backends

- **winit (development).** `winit::init::<GlesRenderer>()` returns a window plus renderer; input arrives as winit events. One fake output matches the window size.
- **udev (hardware).** `LibSeatSession::new()` obtains device access from logind or seatd. `UdevBackend` enumerates GPUs and watches hot-plug. Per GPU: open via the session, create `DrmDevice`, `GbmDevice`, an EGL display, a `GlesRenderer`, and per connected monitor a `DrmCompositor` on a free CRTC. Input: `Libinput::new_with_udev(LibinputSessionInterface::from(session))` + `udev_assign_seat`, wrapped in `LibinputInputBackend`. Session pause/activate events handle VT switching (Ctrl+Alt+F2).
- **Reference code.** anvil (full-featured) and smallvil (minimal) in the Smithay repo are the best study material; read smallvil first.
- **As built in M4.** `waydesk` picks the backend itself: nested when `WAYLAND_DISPLAY` or `DISPLAY` is set, hardware otherwise; `--backend winit|udev` overrides. The udev backend drives monitors from the primary GPU only, with a plain `GlesRenderer` (no `MultiRenderer`); hybrid laptops whose external ports hang off a second GPU are post-MVP. It renders only when something changed: a monitor with a queued frame waits for that frame's vblank before drawing the next, and when a redraw had no damage, waiting clients get their frame callback one refresh later (so a client committing nothing can't spin the loop). Scan-out uses 8-bit formats; overlay planes are disabled on NVIDIA, as in anvil. Monitor plug and unplug come from udev "changed" events and `DrmScanner`. Decorations are rasterized at the highest scale of the monitors a window is on, so they stay sharp on HiDPI screens.

## 5. Plugin system

Waycore loads its policy plugins as WebAssembly components. Desktop shell programs run as separate Wayland clients.

### Options considered

| Approach | How it works | Strengths | Weaknesses |
| --- | --- | --- | --- |
| Compiled-in Rust traits | Plugins are crates linked into the binary, enabled in config | Zero overhead, full type safety, easy to debug | Adding a plugin means rebuilding Waycore |
| Rust dynamic libraries (`libloading`, `abi_stable`) | `.so` files loaded at runtime | Native speed | Rust has no stable ABI: plugins must match the exact compiler and crate versions; one panic or segfault kills the session |
| WebAssembly components (`wasmtime` + WIT) | `.wasm` files run in a sandbox; the API is defined in a WIT interface file | Crash- and memory-isolated, hot-reloadable, stable ABI, any language (Rust, C, Zig, Go, JS) | Calls cost microseconds, not nanoseconds; plugins can't touch the GPU directly |
| Embedded scripting (Lua via `mlua`, or Rhai) | Scripts call bound functions, AwesomeWM-style | Very approachable config-as-code | Another language to bind and document; weaker typing; slow for heavy logic |
| External process over IPC | A daemon talks JSON over a Unix socket (like sway/Hyprland IPC) | Total isolation, any language, survives compositor restarts | Round-trip latency: fine for reacting to events, too slow for per-frame or per-key decisions |
| Wayland clients with extra protocols | Bars, docks, launchers are normal apps using layer-shell and friends | The standard Wayland way; reuses existing tools (Waybar, fuzzel, swaybg, mako) | Only for things that are themselves surfaces |

### Component plugins

The host implements the four plugin roles through `wit/plugin.wit` and `wit/types.wit`. Each configured slot gets its own instance. The component receives a desktop snapshot and a typed hook, then returns a decision and queued commands. The init hook includes the role and the plugin's TOML table. A component has no WASI imports, but can ask Waycore to run programs and perform other commands, so configure only trusted plugins. Instruction and memory limits apply, and a failed hook disables its slot.

Select a component with a `wasm:/absolute/path/to/plugin.wasm` value in `[plugins]`. Use the same full value as a quoted key under `[plugin]` for its configuration. For example:

```toml
[plugins]
wm = "wasm:/home/me/.config/waydesk/plugins/floating.wasm"
input_filters = ["keybinds"]

[plugin."wasm:/home/me/.config/waydesk/plugins/floating.wasm"]
gap = 8
```

Use `waycorectl reload` after replacing a component file to create a fresh instance. Existing name-only observer components continue to use `wit/observer.wit`. The bundled policies are built with `resources/build-plugins.sh`. Install `wasm-tools` and the Rust `wasm32-unknown-unknown` target before running the script. The resulting `.wasm` files are stored in `target/plugins` for development and in `share/waycore/plugins` under the install prefix.

A short name such as `keybinds` resolves to `keybinds.wasm` in the `plugins` directory beside the active config, then `WAYCORE_PLUGIN_DIR`, then the installed or build directory. The name also continues to select the same config table, such as `[plugin.keybinds]`.

**Out-of-process shell.** The *shell* (panels, docks, launchers, wallpaper, notifications, lock screen) is made of ordinary Wayland clients using layer-shell, foreign-toplevel and workspace protocols. Scripts and daemons use the IPC socket or D-Bus. Nothing here can stall a frame.

**Webview shell clients.** `waycore-webview` is an optional, separate client library
using Wry + GTK 3 + WebKitGTK + gtk-layer-shell. It hosts trusted local HTML/CSS/JS
as background desktops or edge-anchored taskbars on each monitor, including
monitor hotplug. A bounded asynchronous bridge exposes IPC queries, commands
and events as `window.waycore`; the event stream reconnects after a disconnect.
The IPC window list includes minimized windows for taskbar restoration, while
plugin snapshots continue to contain only visible windows. WebKit never runs
on the compositor's calloop thread. `waydesk/examples/web-shell.rs` is the
reference client; `waydesk/webview/` holds its frontend. See [WEBVIEW.md](WEBVIEW.md)
for dependencies, running it and using the library in another desktop.


**Why the shell is not an in-process plugin.** A shell draws lots of UI (text, icons, menus). Writing that inside the compositor means re-inventing a toolkit. As a separate client it can use GTK4 (`gtk4-layer-shell`), Qt, or Rust (`smithay-client-toolkit`, iced), and a crash only restarts the bar. Waycore's job is to give such clients more power than other compositors do, via extra protocols (section 9) and a Waycore-specific protocol for anything missing.

**What plugins must never do.** Block. Every hook runs on the compositor thread inside the frame budget (16.6 ms at 60 Hz, 6.9 ms at 144 Hz). Hooks get a time budget; slow work goes to `Context::spawn_task` or an external process.

## 6. Plugin API surface

The API has four verbs: plugins **observe** events, **answer** hooks, **issue** commands and **query** read-only state. Every entry point (plugins, keybindings, IPC, D-Bus) speaks the same `Event` and `Command` types, so a feature exposed once is exposed everywhere.

### Roles and observers

- **Role slots** are exclusive: exactly one `WindowManager` and one `Decorator` are active at a time. Swapping the WM is a config change (or, later, a hot reload).
- **Observers** are unlimited: they receive events and may issue commands (an auto-tiler for one app, a logger, a "focus follows mouse" helper).
- **Input filters** run in configured priority order on every key and button; the first to return `Flow::Consume` swallows the event.

### Rust policy helpers used by the bundled components

```rust
pub trait Plugin: 'static {
    fn init(&mut self, cx: &mut Context) -> Result<(), PluginError> { Ok(()) }
    fn on_event(&mut self, cx: &mut Context, event: &Event) {}
    fn shutdown(&mut self, cx: &mut Context) {}
}

pub trait WindowManager: Plugin {
    /// A new toplevel wants to appear. Decide where and how big.
    fn place(&mut self, cx: &mut Context, win: &WindowInfo) -> Placement;
    /// Outputs, usable area or the window set changed. Return the full layout.
    fn arrange(&mut self, cx: &mut Context, output: OutputId) -> Vec<(WindowId, Rect)>;
    /// A client asked to move/resize/maximize/fullscreen/minimize itself.
    fn on_request(&mut self, cx: &mut Context, req: &WindowRequest) -> RequestReply;
}

pub trait Decorator: Plugin {
    fn mode(&mut self, cx: &mut Context, win: &WindowInfo, client_pref: Option<DecoMode>) -> DecoMode;
    fn layout(&mut self, cx: &mut Context, win: &WindowInfo) -> DecoLayout;   // insets + hit regions
    fn draw(&mut self, cx: &mut Context, win: &WindowInfo, canvas: &mut Canvas); // primitives, see section 7
}

pub trait InputFilter: Plugin {
    fn on_key(&mut self, cx: &mut Context, key: &KeyEvent) -> Flow;          // Pass | Consume
    fn on_pointer(&mut self, cx: &mut Context, ev: &PointerEvent) -> Flow;
}
```

`Context` is the plugin's handle to the compositor: `cx.windows()`, `cx.window(id)`, `cx.outputs()`, `cx.active_output()`, `cx.focused()`, `cx.cursor_position()`, `cx.settings()` (e.g. `nested`, to pick the Mod key), `cx.run(Command)` and `cx.config::<T>()` (the plugin's own `[plugin.<name>]` table, deserialized with serde). Plugins log with `tracing`. Plugins never hold references into compositor state; they get a `World` snapshot (`WindowInfo`, `OutputInfo`) and ids. Every hook, the decorator's included, gets a `Context`, so a decorator can read its config and issue commands like any other plugin. `cx.timer` and `cx.spawn_task` are not in API v0.1 yet.

`KeyEvent` carries the key's unshifted Latin xkb name (`"q"`, `"Return"`) so plugins needn't link xkbcommon; filters see presses only, and the release of a consumed key is swallowed by the core. `PointerEvent` (button presses) carries the window under the pointer, frame included. `WindowManager::place` runs when the window's first buffer arrives, so it knows the app's size; `arrange` runs after windows open or close and when an output changes.

### Events (observable)

| Group | Events |
| --- | --- |
| Windows | `WindowOpened`, `WindowClosed`, `WindowTitleChanged`, `WindowAppIdChanged`, `WindowGeometryChanged`, `WindowStateChanged` (maximized, fullscreen, minimized), `WindowUrgent` |
| Focus | `FocusChanged { old, new }` |
| Outputs | `OutputAdded`, `OutputRemoved`, `OutputModeChanged`, `UsableAreaChanged` |
| Input | `KeyPressed`, `KeyReleased`, `PointerButton`, `PointerMotion` (opt-in, high volume), `Gesture` (later) |
| Session | `Startup`, `ConfigReloaded`, `ShutdownRequested`, `ClientConnected`, `ClientDisconnected` |
| Outputs (built) | `OutputAdded`, `OutputRemoved` (M4) |
| Layer shell | `LayerSurfaceMapped`, `LayerSurfaceUnmapped` |

Events are queued as state changes and delivered once per event-loop iteration, after the change is complete, so a plugin never sees a half-updated world.

### Commands (actionable)

```rust
pub enum Command {
    Spawn { cmd: Vec<String>, env: Vec<(String, String)> },
    SpawnTerminal,                           // programs.terminal (M3)
    SpawnInTerminal { cmd: Vec<String> },   // programs.terminal + programs.terminal_exec_args
    Quit,
    ReloadConfig,
    Focus(WindowId),
    Close(WindowId),
    Kill(WindowId),
    SetGeometry(WindowId, Rect),
    Move(WindowId, Point),
    Raise(WindowId),
    SetState(WindowId, WindowStateChange),  // maximize, fullscreen, minimize, restore
    BeginInteractiveMove(WindowId),
    BeginInteractiveResize(WindowId, Edges),
    SetOutputConfig(OutputId, OutputConfig), // mode, position, scale, transform
    SetKeymap(XkbConfig),
    BindKey { combo: KeyCombo, action: Box<Command> },
    Plugin { target: String, method: String, payload: serde_json::Value }, // plugin-to-plugin
}
```

Commands are validated and applied by the core in order. Invalid ones (closed window, unknown output) return an error to the caller instead of panicking.

M3 implements everything above except `SetOutputConfig` (added in M4), `SetKeymap`, `BindKey` and `Plugin` (later; keybindings live in the `keybinds` plugin's config for now). `SetState` supports maximize; fullscreen and minimize come with M6's taskbar protocols. Commands are logged and skipped when their window is gone.

### External API (tier 3)

- **IPC socket** at `$XDG_RUNTIME_DIR/waycore-$WAYLAND_DISPLAY.sock`, newline-delimited JSON. Requests: `{"command":{"spawn":{"cmd":["nautilus"]}}}`, `{"query":"windows"}`, `{"subscribe":["window_opened","focus_changed"]}`. A small `waycorectl` CLI wraps it. Path is exported as `WAYCORE_SOCKET`. Queries: `windows`, `outputs`, `focused`, `plugins`, `version`. Events carry their name in `"type"`. A client whose socket buffer is full is disconnected: the compositor never waits for IPC. For debugging, `{"screenshot":"/abs/path.png"}` (`waycorectl screenshot`) renders the next frame offscreen and saves it; it is not a substitute for the screencopy protocol.
- **D-Bus service** `org.waycore.Compositor` on the session bus (via `zbus`): methods mirror commands, signals mirror events. Lets GNOME-style apps and scripts in any language integrate without a custom client. Post-MVP.
- **Wayland protocols** for shell clients (section 9), plus a `waycore_shell_v1` protocol for privileged extras we add later.

**Versioning.** The API crate (`waycore-api`) carries a semver version. Plugins declare the version they were built against; the host refuses incompatible majors. Events and commands are `#[non_exhaustive]` so adding variants is not a breaking change.

### Building a desktop on Waycore

Waycore is meant to be the base other desktops build on, Waydesk first. A desktop doesn't fork Waycore; it ships its own small compositor binary that depends on the `waycore-core` library crate:

```rust
let desktop = Desktop::new("waydesk", "Waydesk")
    .with_config_defaults("[plugins]\nwm = \"floating\"\n")?;
waycore_core::Builder::new(desktop)
    .parse_args()?                            // --config, --backend, --help
    .run()
```

`waydesk/src/main.rs` is the example implementation (`cargo run -p waydesk`).
`waydesk/examples/minidesk.rs` demonstrates custom defaults (`cargo run -p waydesk --example minidesk`).

- **`Desktop`** (in `waycore-core`) holds what differs per desktop. Its `id` names the config folder (`~/.config/<id>/config.toml`), the log folder (`~/.local/state/<id>/<id>.log`), the optional systemd target (`<id>-session.target`) and `XDG_SESSION_DESKTOP`. Its `name` becomes `XDG_CURRENT_DESKTOP`, which the portal matches against `<id>-portals.conf`.
- **Config defaults.** The desktop's defaults are TOML; the user's file is laid over them (tables merge key by key, other values and arrays replace). They are validated when the binary builds its `Desktop`, so they can't be what stops a session from starting.
- **Shared across desktops:** the IPC socket and `WAYCORE_SOCKET`, so `waycorectl` works with every desktop built on Waycore.
- **The desktop ships its own session files** (`<id>.desktop`, `<id>-session`, `<id>-session.target`, `<id>-portals.conf`); Waydesk's files in `resources/` are the model.
- **Shell pieces are separate clients.** Panels, launchers and overlays are ordinary Wayland clients, drawn with any toolkit or graphics API (purple-gfx, GTK4). They talk to the compositor through protocols (section 9), never by linking into it.

## 7. Window decorations

Waycore draws server-side decorations (SSD) for every client that accepts them, using a `Decorator` plugin; clients that insist on drawing their own (CSD) are left alone. Decorations are compositor-drawn primitives, not a separate client.

### CSD vs SSD, briefly

- **Client-side (CSD):** the app draws its own title bar, shadows and buttons inside its buffer. GTK apps such as gnome-terminal and Nautilus do this with a headerbar regardless of what the compositor offers.
- **Server-side (SSD):** the app draws only its content; the compositor draws the frame around it. Qt apps, foot, Alacritty, kitty and Firefox (with its title bar setting off) accept SSD.
- **Negotiation** uses `xdg-decoration-unstable-v1`. A client creates a decoration object and may state a preferred mode; the compositor answers in the next `configure` with the mode it chose. A client that never creates the object is CSD by definition.

### How a Decorator works

1. **Mode.** `Decorator::mode()` gets the client's preference and returns `ServerSide` or `ClientSide`. The default plugin honours the client; a "force SSD" plugin could always say server-side (the client may still draw its own).
2. **Layout.** `Decorator::layout()` returns `DecoLayout { insets, regions }`. Insets (e.g. top 30 px, sides 1 px) tell the core how much frame surrounds the window's content. Regions are hit-test rectangles with actions: `Move`, `Resize(Edges)`, `Close`, `Maximize`, `Minimize`, `Menu`, or `Custom(u32)` routed back to the plugin.
3. **Draw.** `Decorator::draw()` fills a `Canvas` with primitives: filled rect, rounded rect, border, text (font, size, colour), icon (named or RGBA). The core turns them into render elements: solid colours become `SolidColorRenderElement`s; text and icons are rasterized once (`cosmic-text` for shaping + `tiny-skia`) into a cached texture. Redraw happens only when title, focus, size or theme change.
4. **Input.** Pointer events landing on the frame never reach the client. The core checks regions first; `Move` and `Resize` start the same grabs as Super+drag, `Close` sends `xdg_toplevel.close`.

**As built in M3.** The core draws each frame on the CPU into four strips (top, bottom, left, right) with `tiny-skia` and `cosmic-text`, one `MemoryRenderBuffer` per strip, and redraws only when title, focus, size or maximized state change. The middle is never drawn: the app covers it. System fonts load on the first title drawn (about 0.2 s, once). A frame is drawn only after the app has *acked* a configure with `ServerSide`, so there's never a double title bar. Render order is per window (popups, surfaces, frame), so a lower window's title bar never covers a higher window. Clicks on frame pixels never reach the app. `Minimize` and `Menu` regions are accepted but ignored until a taskbar and a menu exist. `deco-basic` adds a 4 px invisible resize margin around its 1 px border, and drops border and margin when maximized.

**Escape hatch for tier-2 plugins.** A WASM decorator may skip primitives and return a whole RGBA bitmap per edge (drawn with `tiny-skia` inside the sandbox). Slower, but unlimited styling.

**Geometry rules.** The window's *visual* size = content + insets. When a WM sets a window to 800×600, the core subtracts insets before sending `configure`, so the frame plus content fills exactly 800×600. Maximized and fullscreen windows hide the frame on request of the plugin.

**MVP decorator (`deco-basic`).** A 28 px title bar in a theme colour, title text left-aligned, close and maximize buttons on the right (minimize waits for M6), a 1 px border, focused vs unfocused colours from config (`[plugin.deco-basic]`). It honours the app's preferred mode unless `force = true`.

## 8. Session startup and D-Bus

gnome-terminal works only if the D-Bus session bus knows Waycore's `WAYLAND_DISPLAY`. Waycore must push its environment into the bus's activation environment (and systemd's) before launching anything; this is the single most common reason gnome-terminal fails on new compositors.

### What D-Bus is

D-Bus is a message bus for local IPC. Programs connect to a bus daemon (dbus-daemon or dbus-broker), claim names like `org.gnome.Terminal`, and call each other's methods or listen for signals.

- **System bus** (`/run/dbus/system_bus_socket`): system services such as NetworkManager, logind, UPower.
- **Session bus** (one per login, address in `DBUS_SESSION_BUS_ADDRESS`, usually `unix:path=/run/user/1000/bus`): desktop apps, settings (dconf), accessibility (at-spi), portals, notifications.
- **Activation**: calling a name nobody owns makes the bus start the service that provides it. On systemd systems the bus asks `systemd --user` to start a unit.

### Why gnome-terminal is the hard case

`gnome-terminal` is only a launcher. It asks the session bus for `org.gnome.Terminal`; the bus activates `gnome-terminal-server` through systemd. That server is a child of systemd, not of Waycore, so it does not inherit Waycore's environment. Without `WAYLAND_DISPLAY` it cannot find the compositor and exits ("Process org.gnome.Terminal exited with status 10"). Sway users hit this and fixed it with `dbus-update-activation-environment WAYLAND_DISPLAY` ([Guix bug 52031](https://issues.guix.gnu.org/52031)). Waycore does the equivalent itself.

### Startup sequence

1. **Launch.** A login manager (GDM, SDDM, greetd) starts Waycore from `/usr/share/wayland-sessions/waydesk.desktop`, or you run it from a TTY. With systemd-logind, `XDG_RUNTIME_DIR` exists and the user's session bus is already running. On a TTY without one (non-systemd distros), launch via `dbus-run-session waydesk`. Waycore checks for `DBUS_SESSION_BUS_ADDRESS` (or `$XDG_RUNTIME_DIR/bus`) and warns loudly if neither exists.
2. **Seat and devices.** Open a libseat session; take DRM and input devices.
3. **Socket.** Create `wayland-N`; set in Waycore's own environment: `WAYLAND_DISPLAY`, `XDG_SESSION_TYPE=wayland`, `XDG_CURRENT_DESKTOP=Waycore`, `XDG_SESSION_DESKTOP=waycore`, `WAYCORE_SOCKET`; later `DISPLAY` when XWayland is up.
4. **Export.** Call `org.freedesktop.DBus.UpdateActivationEnvironment` on the session bus and `org.freedesktop.systemd1.Manager.SetEnvironment` on the systemd user manager, both via `zbus` (no subprocesses). This is what `dbus-update-activation-environment --systemd …` does.
5. **Session target (optional, systemd).** Start `waydesk-session.target`, which `BindsTo=graphical-session.target`, so user services that wait for a graphical session (portals, notification daemons, polkit agents) start.
6. **Autostart.** Run the `autostart` commands from config, the terminal first. Spawned children inherit Waycore's environment directly.
7. **Exit.** Stop the target and unset the exported variables, so stale `WAYLAND_DISPLAY` values don't leak into the next session. Logging out sends SIGTERM; Waycore receives SIGTERM, SIGINT and SIGHUP through the event loop and quits cleanly, so this cleanup runs. The signals are blocked before any thread starts (threads inherit the mask, and a thread without it would be killed by the signal's default action), and unblocked again in every spawned app. If `systemd --user` already had any of the variables (another session of the same user, e.g. GNOME on another VT), Waycore remembers those values and restores them on exit instead of unsetting them.

### Nested sessions

Nested (winit backend), Waycore shares your desktop's session bus and `systemd --user`. Exporting `WAYLAND_DISPLAY` there would make your real desktop's D-Bus-started apps (gnome-terminal, Nautilus) open inside Waycore. So:

- On real hardware: export to the session bus and to systemd.
- Nested on the desktop's own bus (`$XDG_RUNTIME_DIR/bus`): export nothing and log a warning. D-Bus-started apps then open on the host.
- Nested on a private bus: export to that bus only. Run `dbus-run-session cargo run` to test gnome-terminal and friends nested; the bus starts its own `gnome-terminal-server`, portals and so on, all inside Waycore.

`waycore --config <path>` runs with another config file, e.g. one whose `programs.autostart` starts gnome-terminal.

### Other session pieces apps expect

- **xdg-desktop-portal** — file choosers, dark-mode setting, open-URI, screenshots; used by GTK4, Firefox and every Flatpak. Ship `/usr/share/xdg-desktop-portal/waycore-portals.conf` with `default=gtk`; the portal matches it against `XDG_CURRENT_DESKTOP=Waycore`. Screen-cast portals need screencopy (post-MVP).
- **Accessibility bus (at-spi)** — apps start it on demand over D-Bus; nothing to do.
- **Secrets (gnome-keyring) and polkit agent** — optional for MVP; recommended via autostart.
- **XWayland** — Waycore starts Xwayland at startup (Smithay's `XWayland` + `X11Wm`), then exports `DISPLAY` the same way as step 4. Autostart waits until Xwayland is ready (at most 5 s), so X11 programs in it find `DISPLAY`. Changed from "on demand" in M5: Smithay creates the X11 sockets and starts the server in one call, so a lazy start would mean re-implementing its socket setup. `[xwayland] enabled = false` turns it off.

### MVP acceptance test

- [ ] Waycore starts from the login manager and opens gnome-terminal automatically
- [ ] From that terminal, `nautilus`, `gnome-text-editor`, `firefox` and `gnome-calculator` open as windows
- [ ] Running `gnome-terminal` again opens a second window (server reused over D-Bus)
- [ ] Copy in one app, paste in another
- [ ] A GTK file chooser opens (portal works)
- [ ] Closing Waycore leaves no stale `WAYLAND_DISPLAY` in `systemctl --user show-environment`

## 9. Protocol support

The MVP needs about 15 protocols; most have ready-made Smithay helpers. Milestone numbers refer to section 10. Module paths are under `smithay::wayland::` unless noted; confirm names against the Smithay revision we pin.

| Protocol | What it gives apps | Smithay helper | Milestone |
| --- | --- | --- | --- |
| `wl_compositor`, `wl_subcompositor` | Surfaces and sub-surfaces | `compositor` | M1 |
| `wl_shm` | CPU-memory buffers | `shm` | M1 |
| `xdg_wm_base` (xdg-shell) | Windows and popups | `shell::xdg` | M1 |
| `wl_seat` | Keyboard and pointer | `smithay::input::Seat` | M1 |
| `wl_output`, `xdg-output` | Monitor size, position, scale | `output` | M1 |
| `wl_data_device_manager` | Clipboard, drag-and-drop | `selection::data_device` | M2 |
| `zwp_primary_selection_v1` | Middle-click paste (off by default; primary\_selection = true in config enables it) | `selection::primary_selection` | M2 |
| `zwp_linux_dmabuf_v1` | GPU buffers (GTK4, Firefox, games) | `dmabuf` | M2 |
| `xdg_activation_v1` | Focus handoff when one app opens another | `xdg_activation` | M2 |
| `wp_viewporter` | Scaled/cropped surfaces (video) | `viewporter` | M2 |
| `zxdg_decoration_manager_v1` | Server-side decoration negotiation | `shell::xdg::decoration` | M3 |
| XWayland | X11 apps | `smithay::xwayland` | M5 |
| `zwlr_layer_shell_v1` | Bars, docks, wallpapers, launchers; its `overlay` layer draws above fullscreen windows | `shell::wlr_layer` | M6 |
| `wp_cursor_shape_v1` | Named cursors without cursor surfaces | `cursor_shape` | M6 |
| `wp_presentation` | Frame timing for video players | `presentation` | M6 |
| `ext-foreign-toplevel-list`, `wlr-foreign-toplevel-management` | Taskbars, window switchers | `foreign_toplevel_list` (ext); wlr variant ours (`handlers/foreign_toplevel.rs`) | M6 |
| `wlr-data-control` / `ext-data-control` | Clipboard managers, wl-clipboard | `selection::wlr_data_control` | M6 |
| `wp_fractional_scale_v1` | Crisp HiDPI at 125%, 150% | `fractional_scale` | Post-MVP |
| `text-input-v3`, `input-method-v2` | Input methods (CJK, emoji) | `text_input`, `input_method` | Post-MVP |
| `pointer-constraints`, `relative-pointer` | Games, 3D apps | `pointer_constraints`, `relative_pointer` | Overlays |
| `waycore_overlay_v1` (ours) | Overlays attached to one app's window (see "Overlays" below) | custom | Overlays |
| `ext-session-lock` | Screen lockers (swaylock) | `session_lock` | Post-MVP |
| `idle-inhibit`, `ext-idle-notify` | Video players stop screen blanking; idle daemons | `idle_inhibit`, `idle_notify` | Post-MVP |
| `virtual-keyboard`, `wlr-virtual-pointer` | Automation (wtype, on-screen keyboards) | `virtual_keyboard`; pointer custom | Post-MVP |
| `wlr-screencopy` | Screenshots, screen sharing | Custom v3 implementation, shared-memory buffers; offscreen rendering and full-frame damage | Implemented |
| `ext-image-copy-capture` | Screenshots, screen sharing | Smithay support to evaluate | Post-MVP |
| `ext-workspace` | Workspace widgets in bars | custom | Post-MVP |

### Overlays

An *overlay* is a picture drawn on top of an app, even a fullscreen game: a Steam-style in-game menu, an FPS counter, a chat or recording widget. Waydesk (and any other desktop on Waycore) should be able to make one with any toolkit or graphics API.

**Two ways to build one.** Steam injects a library into the game (`LD_PRELOAD`) that hooks the game's Vulkan or OpenGL "present" call and draws its menu into the game's own frames. That needs code for every graphics API, breaks when the game changes how it presents, and trips anti-cheat. The other way, gamescope's, is to make the overlay a separate Wayland client and have the *compositor* draw its surface above the game. The compositor already holds every app's finished buffers, so this works for any app, whatever it draws with, X11 games under Xwayland included. **Waycore uses the compositor way and never injects into apps** (decision 12).

**Output-wide overlays: layer-shell.** `zwlr_layer_shell_v1` has four layers: background, bottom, top and overlay. Waycore stacks them as background → bottom → windows → top → fullscreen window → overlay, so an `overlay` layer surface covers a whole monitor, fullscreen games included. This needs nothing new beyond M6, as long as M6 draws the overlay layer above fullscreen windows.

**Per-app overlays: `waycore_overlay_v1`.** Layer surfaces belong to a monitor, not to a window. For an overlay that sits on one app (follows its window when it moves or resizes, stays under windows stacked above it, disappears when it closes), Waycore adds a small protocol of its own:

- `get_overlay(new_id, wl_surface, target)`: makes the surface an overlay of `target`, an `ext_foreign_toplevel_handle_v1`, so overlay clients name windows the same standard way taskbars do.
- Events: `configure(width, height)` with the target's content size; `target_state(focused, fullscreen)`; `closed` when the target goes away.
- Requests: `set_input_mode(passthrough | capture)`.

The compositor draws the overlay right after its target, clipped to the target's content, in the target's place in the stack.

**Input.** In *passthrough* mode the overlay gets no input; it also sets an empty input region (`wl_surface.set_input_region`), the standard way to let clicks fall through. That suits HUDs and counters. In *capture* mode the overlay gets the keyboard and pointer while the app keeps its activated state, so a game doesn't pause just because the menu opened (whether it should pause is the app's business). If the game had locked or confined the pointer (pointer-constraints) or was reading raw motion (relative-pointer), Waycore suspends that and shows the cursor while capture lasts, then restores it.

**The toggle key.** Wayland clients can't grab global hotkeys, and every action goes through `Command`. So the key (for example Shift+Tab) is a binding in the `keybinds` plugin, which sees keys before any app does, and runs a command such as `SetOverlayCapture { window, capture }`. The overlay client learns about it from an `input_mode` event. A game that uses keyboard-shortcuts-inhibit must not be able to swallow this key, the same rule as VT switching.

**Performance.** A fullscreen game is normally shown by *direct scanout*: its buffer goes straight to the display with no compositing copy. Drawing anything on top normally ends that. `DrmCompositor` tries to put small surfaces on a hardware *overlay plane* (a second layer the display hardware blends itself), so a small HUD can often keep the game on direct scanout; a big menu costs one composited frame per refresh while it is open. Overlays get their own frame callbacks and redraw at their own pace.

**Policy.** Overlays aren't windows: they get no `WindowId` and the WM plugin doesn't place them. With permissions fully open (decision 8), any client may create one, but the overlay manager goes through the same per-client filter hook as other globals, so a permissions plugin can later restrict it.

**Permissive defaults.** Every global above is advertised to every client. A later `permissions` plugin can filter globals per client using Smithay's per-client global filters and `wp_security_context` (which Flatpak uses to tag sandboxed clients).

## 10. Implementation plan

Seven milestones take Waycore from an empty window to the MVP. Everything through M3 runs nested inside your current desktop, so you never need to reboot or switch VTs while learning; real hardware arrives at M4. Each milestone ends in a demo you can run.

*Diagram: roadmap · 7 milestones, exit test per gate. See the [live design doc](https://claude.ai/artifact/PSEeppiDwTQg9Gr5hErvLk).*

No dates yet: sizing depends on how much time you have each week, which we can add once M0 shows the pace.

### M0 — Skeleton

Exit: `cargo run` opens a window filled with a solid colour and quits on Escape.

- [x] Cargo workspace with the crates from section 11; Smithay pinned to a git revision (`46643d2`, 2026-11-26). Later-milestone crates are empty stubs; `waycorectl` is outside `default-members`, so use `--workspace` to build it
- [x] `tracing` + `tracing-subscriber` logging, `RUST_LOG` filters
- [x] calloop `EventLoop`, `Display`, `ListeningSocketSource`, `ClientState`
- [x] winit backend: window, `GlesRenderer`, `OutputDamageTracker`, clear colour
- [x] Read smallvil end to end before writing M1

### M1 — First windows

Exit: `WAYLAND_DISPLAY=wayland-1 foot` (or `weston-terminal`) opens inside Waycore, takes keyboard input, and can be moved with Super+drag.

- [x] Globals: compositor, subcompositor, shm, xdg-shell, seat, output (+ xdg-output). Also `wl_data_device_manager` (clipboard, drag-and-drop), pulled forward from M2 because foot refuses to start without it
- [x] `CompositorHandler::commit`: buffer import, initial configure, map on first commit
- [x] `Space<Window>`; render windows and popups; send frame callbacks
- [x] Keyboard (xkbcommon keymap from config) and pointer; click-to-focus; raise on focus
- [x] `MoveSurfaceGrab`, `ResizeSurfaceGrab`; honour `xdg_toplevel.move/resize` requests. Also Mod+right-drag resizes from the nearest corner
- [x] Client cursor surfaces + a default xcursor theme image
- [x] Hard-coded keybinds: Mod+Enter spawns terminal, Mod+Q closes, Mod+Shift+E quits. They already go through `Command` (`waycore-api` has a first `WindowId` + `Command`)

**Mod key.** Mod is Super on real hardware and Alt when nested (winit backend), as in niri: host desktops keep Super combos and Super+drag for themselves (GNOME moves its own windows with Super+drag). Escape no longer quits; it goes to clients.

**Config (early slice).** `waycore_core::config` already loads `~/.config/waydesk/config.toml` with `[programs] terminal` and `[input.keyboard]` (xkb layout, variant, options, repeat). A missing or invalid file falls back to defaults with a logged error. Live reload remains M3. `resources/default-config.toml` documents every option.

### M2 — Session, D-Bus and real apps

Exit: gnome-terminal opens nested; from it, Nautilus, Firefox and gnome-text-editor launch; copy/paste works between them.

- [x] Environment setup and export over D-Bus and systemd with `zbus` (section 8). Nested runs export only to a private bus, never to the host's bus or systemd (see "Nested sessions" in section 8)
- [x] `Command::Spawn` with proper process handling: setsid, double fork (init reaps the program, no reaper threads), Waycore's env plus the session variables; `programs.autostart` in config
- [x] Clipboard and drag-and-drop (`wl_data_device_manager`, since M1); primary selection only with `[clipboard] primary_selection = true`, otherwise the global isn't created (verified with foot). Copy/paste between two apps still to be checked by hand
- [x] linux-dmabuf v4 with feedback (render node from the EGL device; falls back to v3), viewporter
- [x] xdg-activation: tokens only for the client with the latest keyboard/pointer enter, valid 10 s
- [x] Popup positioning (xdg\_positioner constraints: flip/slide inside the output) and popup grabs (menus take input, click outside dismisses)
- [ ] Test matrix (nested, private bus): gnome-terminal GTK3 ✓ (second window reuses the D-Bus-activated server ✓), Nautilus GTK4 ✓, VS Code Electron/Wayland ✓, Firefox ✓ (checked by hand). Not installed yet: Qt6, Chromium, gnome-text-editor

**Fixed along the way.** Focusing a new window sent its first `configure` before the client's initial commit, which xdg-shell doesn't allow. Windows now get their activated state with the initial configure instead.

**Known issue (NVIDIA, nested).** `eglQuerySurface(EGL_BUFFER_AGE_EXT)` on the winit window sometimes fails with `EGL_BAD_SURFACE` around frames that contain client dmabufs; Smithay logs it as an ERROR. Harmless: the frame is redrawn in full. Revisit with the udev backend (M4), which doesn't use an EGL window surface.

### M3 — Plugin API v0 and config

Exit: the window manager, decorations and keybindings are built-in plugins selected in `config.toml`; swapping `wm = "floating"` for a toy `wm = "cascade"` changes placement without touching core code. ✓ (verified nested: saving the config switched placement live, and `decorator = "none"` handed title bars back to the apps)

- [x] `waycore-api` crate: `Plugin`, `WindowManager`, `Decorator`, `InputFilter`, `Event`, `Command`, `WindowInfo`, `Context` (API 0.1; see "As built in M3" in section 6)
- [x] `PluginHost` (`waycore-plugins`): role slots, observers, priority-ordered input filters, event queue, panic catching (`catch_unwind`) that disables a failing plugin. A missing WM falls back to top-left placement; a missing decorator means every app draws its own
- [x] Move existing logic into plugins: `wm-floating` (`floating`, plus the toy `cascade`), `keybinds` (bindings from `[plugin.keybinds.bind]`, and Mod+drag), `deco-basic`
- [x] xdg-decoration negotiation; decoration rendering and hit regions (section 7)
- [x] Config loading (serde) with live reload on file change (`notify` crate). Plugins restart with the new config; keyboard layout and repeat apply live; a broken file is reported and ignored. `[plugins]` picks plugins, `[plugin.<name>]` is each plugin's own table. Mod+Shift+R and `waycorectl reload` reload by hand
- [x] IPC socket + `waycorectl` (spawn, list windows, focus, close, kill, maximize, subscribe, plus `screenshot` for debugging)

**Fixed along the way.** Windows are now mapped when their first buffer arrives (not when the toplevel is created), so the WM knows their size when placing them. A killed client's windows are cleaned up at once: wayland-server only runs a dead client's destructors during a dispatch, so the core dispatches that client itself after `Kill`. On NVIDIA, reading pixels back from the winit window's EGL surface broke the surface, so screenshots render offscreen.

**Not verified by script** (needs a human at the nested window): clicking the title bar, buttons and resize edges, Mod+drag, and typing the keybindings. Hit regions and bindings are covered by unit tests.

### M4 — Real hardware

Exit: choose "Waydesk" in GDM/SDDM, log in, land in Waycore with gnome-terminal open on every monitor setup you own; Ctrl+Alt+F2 and back works. **Not yet verified:** the code is complete and builds, but it has only been run nested. It needs a test from a TTY and from GDM (see "Trying it on hardware" below).

- [x] libseat session; udev GPU discovery; DRM device, GBM, EGL, `GlesRenderer` (`backend/udev/`; primary GPU only)
- [x] `DrmCompositor` per connector (via `DrmOutputManager`); mode selection (config, else the monitor's preferred mode); hot-plug of monitors
- [x] libinput backend; seat assignment; touchpad settings (tap, natural scroll, disable-while-typing, speed) and mouse settings from `[input.touchpad]` / `[input.mouse]`, re-applied on reload. Keyboard LEDs follow Caps Lock / Num Lock. Relative pointer motion is clamped to the monitors and also sent as raw motion (`relative_motion`) for games
- [x] VT switching: pause/resume on session events; Ctrl+Alt+F1...F12 is handled by the core before any plugin, so no plugin can lock you in
- [x] Output layout and scale from config (`[output."DP-1"]`: `mode`, `position`, `scale`, `transform`; unlisted monitors go left to right in name order), applied live on reload; `SetOutputConfig` command (overrides last until the next reload). Checked nested: scale 2 applied live
- [x] `waydesk.desktop` session file; `waydesk-session` wrapper script (starts `dbus-run-session` when there's no session bus); `waydesk-session.target`, started after the environment export and stopped on exit; `resources/install.sh`
- [x] Crash safety net: every panic is logged with a backtrace; on hardware the log goes to `$XDG_STATE_HOME/waydesk/waydesk.log` (previous run: `waydesk.log.old`). The VT is restored by logind/seatd when Waycore exits, even by panicking. SIGTERM/SIGINT/SIGHUP quit cleanly (verified nested)

**Also in M4.** Middle-click paste toggles live on reload (decision 11): turning it off disables the global and takes primary-selection focus away from every app; turning it on creates a fresh global. Frame callbacks now go only to windows on the monitor that drew (windows on no monitor get them from the first one), so apps on two monitors don't redraw twice as often.

**Trying it on hardware.** Build with `cargo build --release --workspace`. From a TTY (Ctrl+Alt+F3, log in): run `target/release/waydesk` (it picks the udev backend when no desktop is running); Ctrl+Alt+F2 (or whichever VT GDM is on) goes back, Super+Shift+E quits. For the login screen: `sudo resources/install.sh`, log out, choose "Waydesk". If anything goes wrong, the log is in `~/.local/state/waydesk/waydesk.log`. NVIDIA's driver needs kernel modesetting (`nvidia-drm.modeset=1`, the default on recent drivers) for GBM; `cat /sys/module/nvidia_drm/parameters/modeset` should say `Y`.

### M5 — XWayland

Exit: `xterm`, `xeyes` and Steam run; X11 windows are managed by the same WM plugin as Wayland windows. **Partly verified (nested):** xterm, xeyes and Steam aren't installed on the dev machine; Firefox (`MOZ_ENABLE_WAYLAND=0`) and VS Code (`--ozone-platform=x11`) ran as X11 apps, placed by the `floating` plugin, focused, maximized and closed through the usual commands. VS Code with its native title bar got `deco-basic` decorations.

- [x] Start Xwayland and export `DISPLAY` — at startup rather than lazily (see section 8, "Other session pieces"); restarted up to 3 times if it crashes (verified by killing it nested). Apps get `DISPLAY` only from our Xwayland: an inherited host `DISPLAY` is removed from children while it isn't up
- [x] `X11Wm` + `XwmHandler`: map, configure, focus, override-redirect menus (`xwayland.rs`). X11 apps may resize themselves but not move once mapped; menus and tooltips place themselves and are drawn on top without a `WindowId`. X11 windows get server-side decorations unless their Motif hints say they draw their own
- [x] Unify `Window` (Wayland and X11) behind the `WindowId` registry: same ids, metadata, WM plugin, decorations, events, IPC. `windows.rs` holds the operations that differ per kind (focus target, close, configure, position), so the rest of the core doesn't match on it. X11 apps learn every move (they place their own menus by it)
- [x] Clipboard bridging between X11 and Wayland via `X11Wm`; X11 apps may read a selection only while one of them is focused. PRIMARY is bridged only with `clipboard.primary_selection = true` (decision 11). Not yet checked by hand (no xclip/wl-clipboard installed)

**Fixed along the way.** Xwayland, started by Smithay, inherited the signals Waycore blocks for the event loop, so it couldn't be stopped with SIGTERM; they're now unblocked on the spawning thread around that call. Exporting the environment a second time (for `DISPLAY`) no longer re-snapshots systemd's previous values with our own.

**Known limits.** `Kill` on an X11 window asks it to close instead (its Wayland client is Xwayland itself, shared by every X11 app). Fullscreen requests from X11 apps are ignored until fullscreen exists for Wayland apps too (M6). Xwayland runs at scale 1: on a HiDPI monitor X11 apps are upscaled and blurry.

### M6 — MVP polish and release

Exit: a week of daily use with Waybar, fuzzel and mako (external shell pieces) and no session crashes.

- [x] Layer shell (`handlers/layer_shell.rs`): stacked background → bottom → windows → top → overlay, for drawing and for clicks; a surface whose input region excludes the point lets clicks through. Exclusive zones shrink each output's *work area*, which WM plugins get as `OutputInfo::work_area` and maximized windows fill (refitted when a panel comes or goes). Keyboard: `exclusive` top/overlay surfaces take every key until they close, then focus returns to the top window; `on_demand` ones are focused by a click. Layer-surface popups stay on their output. Unplugging a monitor closes its layer surfaces. Verified nested with gtk4-layer-shell test clients (bar, wallpaper, exclusive launcher); popups from a layer surface not yet checked by hand
- [x] cursor-shape (every named shape loaded from the xcursor theme at startup; missing ones show the arrow), presentation-time (feedback marked presented at vblank with the kernel's timestamp on hardware; right after the swap nested), foreign-toplevel (`handlers/foreign_toplevel.rs`: ext list through Smithay, wlr management implemented here; activate, close and (un)maximize become `Command`s, minimize and fullscreen are ignored until those states exist), data-control (wlr and ext; middle-click paste through them follows `primary_selection` at startup). Verified nested: globals advertised; foreign-toplevel with a raw-protocol test taskbar (list, state, maximize, close). Not checked by hand: cursor shapes under a real pointer, data-control with wl-clipboard (not installed), presentation timing on hardware
- [ ] Portal config file; sanity checks at startup with clear error messages
- [ ] Packaging (AUR / Nix / Fedora COPR), README, default config with comments
- [ ] Tag v0.1.0

### After the MVP

**Overlays (first post-MVP milestone).** Exit: a Purple test client shows a Steam-style menu over a fullscreen Wayland game and a fullscreen X11 game, toggled with a key, with the game still running underneath. See "Overlays" in section 9.

- [ ] Fullscreen for Wayland and X11 windows (M6), with the layer-shell `overlay` layer drawn above it
- [ ] pointer-constraints and relative-pointer, suspended while an overlay captures input
- [ ] `waycore_overlay_v1` (XML in `protocols/`): targets from `ext-foreign-toplevel-list`, passthrough and capture modes
- [ ] `SetOverlayCapture` command and a default toggle binding in `keybinds`
- [ ] Check that small passthrough overlays leave a fullscreen game on direct scanout (hardware test)


D-Bus API service; tiling WM plugin; workspaces; fractional scaling; screencopy and screen-cast portal; session lock; input methods; animations as a plugin-driven feature; wgpu renderer research (section 12, decision 9); a layer-shell backend for Purple so Waydesk can replace Waybar and fuzzel.

## 11. Repository layout

A Cargo workspace keeps the public API crate free of Smithay types, so plugins never break when Smithay changes.

```
waycore/
├── Cargo.toml                 # workspace; Smithay pinned by git rev
├── crates/
│   ├── waycore-api/           # public traits, commands, events, geometry; no Smithay dependency
│   ├── waycore-core/          # compositor mechanism and desktop startup
│   │   ├── src/runtime/     # Builder, desktop identity, logging, session and Wayland listener
│   │   ├── src/config/      # schema, loading, validation and file watching
│   │   ├── src/compositor/  # state, initialization, lifecycle, windows, commands and outputs
│   │   ├── src/input/       # input events, focus, hit testing and interactive grabs
│   │   ├── src/rendering/   # generic frame composition, decoration rasterization and cursors
│   │   ├── src/protocols/   # Wayland handlers, client data and XWayland integration
│   │   ├── src/backend/     # nested winit; udev session, connectors, input and rendering
│   │   └── src/integration/ # plugin snapshots, dispatch, lifecycle, policy, IPC and config reload
│   ├── waycore-plugins/       # plugin host, dispatch, panic isolation, Wasmtime runtime
│   │   ├── component/         # guest adapter for bundled WASM components
│   │   ├── wm-floating/       # floating and cascade policies
│   │   ├── deco-basic/        # basic decoration policy
│   │   └── keybinds/          # keybinding policy
│   ├── waycore-ipc/           # JSON schema shared by core and waycorectl
│   └── waycore-webview/       # optional webview shell client; GTK/WebKit stay out of the core
├── waycorectl/                # CLI client for the IPC socket
├── resources/                # plugin build script, example config, Waydesk session and installer
├── wit/                      # component interfaces: types, full plugins and legacy observers
├── waydesk/                  # example implementation for testing
│   ├── src/main.rs           # Desktop + Builder with bundled plugins
│   ├── examples/minidesk.rs  # custom desktop identity and policy defaults
│   ├── examples/web-shell.rs # webview desktop and taskbar client (feature: webview)
│   └── webview/              # sample HTML, CSS and JavaScript
└── docs/
```

The core's crate-root `Builder`, `Desktop`, `BackendKind`, `Waycore` and `ClientState`
exports remain stable. Previous module paths (for example `waycore_core::state`
and `waycore_core::render`) are re-exported for compatibility; internal code uses
the subsystem paths above. The calloop callbacks still share one `Waycore` state;
these module boundaries organize responsibilities without changing event ordering.

**Key dependencies:** `smithay` (git), `calloop`, `zbus`, `serde` + `toml`, `notify`, `tracing`, `anyhow`/`thiserror`, `xkbcommon`, `cosmic-text` + `tiny-skia` (decoration text), `serde_json` (IPC), `png` (debug screenshots), later `wasmtime`.

## 12. Decisions

All twelve are decided. The table records each choice and what it changes in the plan; the list under it keeps the original options next to your comments.

| # | Decision | Chosen | What it changes |
| --- | --- | --- | --- |
| 1 | Smithay dependency | Pinned git revision of `master` | M0 pins a rev in the workspace `Cargo.toml`; bump deliberately |
| 2 | Config format | TOML | `waycore_core::config` uses `serde` + `toml`; no embedded scripting language anywhere |
| 3 | License | MIT / Apache-2.0 dual | Ship `LICENSE-MIT.txt` and `LICENSE-APACHE.txt`; plugins may use any license |
| 4 | Default window management | Floating | `wm-floating` is the default WM plugin; tiling comes later as a plugin |
| 5 | XWayland in the MVP | Yes | Stays in M5 |
| 6 | Plugin runtime | WASM components | `wasmtime` + WIT |
| 7 | Shell | Waydesk, your own desktop on Purple / purple-gfx (winit, vello, wgpu), maybe some GTK4 | Waycore provides layer-shell, foreign-toplevel and later `waycore_shell_v1`. winit can't create layer surfaces, so Purple needs a second window backend built on `smithay-client-toolkit` that creates a `zwlr_layer_surface_v1` and gives wgpu its `wl_surface` as a raw window handle. Waybar and fuzzel are used only for testing until then |
| 8 | Permission model | Fully open | Every global goes to every client; filtering hooks stay in the design for later |
| 9 | Renderer | wgpu preferred; GLES acceptable | MVP uses Smithay's `GlesRenderer`, because Smithay ships no wgpu renderer. The core is generic over the renderer and only the backends name GLES (section 4, "Rendering"). wgpu becomes a post-MVP research track (below) |
| 10 | Init systems | Both systemd and seatd/elogind | libseat for devices; the systemd session target is optional, skipped when systemd isn't present |
| 11 | Middle-click paste | Off by default, optional | The zwp\_primary\_selection global is not created unless primary\_selection = true in config, so Wayland apps can't middle-click paste. XWayland's PRIMARY selection isn't bridged to Wayland unless the option is on. Reloading the config creates or removes the global live. |
| 12 | Overlays | Compositor-drawn; never injected into apps | Layer-shell `overlay` layer for whole-monitor overlays, `waycore_overlay_v1` for overlays on one window; works with any graphics API and under Xwayland (section 9, "Overlays") |

**wgpu research track (decision 9).** Two routes, to try after M4. (a) Implement Smithay's `Renderer`, `ImportMem` and `ImportDma` traits on wgpu. The hard part is importing client dmabufs, which wgpu doesn't expose; it needs `wgpu-hal` Vulkan interop (`VK_EXT_external_memory_dma_buf`). (b) Keep GLES for compositing and draw decorations and effects with vello on wgpu offscreen, sharing the result as a dmabuf texture. Route (b) is smaller and reuses Purple's vello code for decorations.

1. **Smithay dependency.** crates.io 0.7.0 (June 2025, stable but over a year behind) or a pinned git revision of `master`. *Recommend git revision,* as niri and COSMIC do; bump it deliberately every few weeks.&#32;
2. **Config format.** TOML (simple, serde-native), KDL (niri's choice, nicer nesting), or a script (Lua). *Recommend TOML* for the MVP; scripted behaviour belongs in plugins, not config.
3. **License.** GPL-3.0 (copyleft, like niri) or MIT/Apache-2.0 (like Smithay). This decides what licenses plugins may use when linked in-process. *Your call;* GPL-3.0 keeps forks open, MIT/Apache invites commercial plugin authors.
4. **Default window management.** Floating (familiar, simplest) or tiling. *Recommend floating* for the MVP, with a tiling plugin as the first post-MVP proof of the API.
5. **XWayland in the MVP?** *Recommend yes (M5):* Steam, many games, JetBrains IDEs on older versions and some Electron apps still need it.
6. **Tier-2 runtime.** WASM components (sandboxed, any language) or Lua (simpler, AwesomeWM-like). *Recommend WASM,* because "permissive" and "plugins can't crash the session" pull in the same direction.
7. **Shell strategy.** Rely on existing tools (Waybar, fuzzel, mako, swaybg) for the MVP, then build our own shell later — in Rust (iced or smithay-client-toolkit) or GTK4 + gtk4-layer-shell. *Recommend existing tools first.*
8. **Permission model.** Fully open for the MVP, or a per-client allowlist from day one. *Recommend open,* with the filtering hooks designed in so a permissions plugin can be added without core changes.
9. **Renderer.** GLES only, or also Pixman (software, for VMs without GPU acceleration). *Recommend GLES first,* Pixman as a fallback in M4 if testing in VMs matters to you.
10. **Init system support.** systemd-only, or also seatd/elogind distros (Void, Alpine, Gentoo OpenRC). libseat covers both for devices; only the session-target step is systemd-specific. *Recommend supporting both;* it costs little.

## 13. Glossary and sources

| Term | Meaning |
| --- | --- |
| Compositor | The Wayland display server: combines client buffers into the screen image and routes input |
| Client | Any app connected to the compositor's socket |
| Global | A protocol interface the compositor advertises via `wl_registry` |
| Surface (`wl_surface`) | A rectangle of pixels a client fills; meaningless until it gets a role |
| Role | What a surface is for: toplevel window, popup, subsurface, cursor, layer surface |
| Toplevel | An application window (`xdg_toplevel`) |
| Layer surface | A surface pinned to a monitor layer (background, bottom, top, overlay): bars, wallpapers |
| Commit | Atomically apply a surface's pending state (buffer, damage, size) |
| Damage | The region of a surface or output that changed and must be redrawn |
| Configure / ack | Compositor proposes size and state; client acknowledges and redraws to match |
| Serial | A number tagging input events; clients pass it back to prove a request (e.g. move) follows real input |
| Seat | A group of input devices used by one person (one keyboard focus, one pointer) |
| Grab | Temporary redirection of all pointer input to a handler, e.g. while dragging a window |
| CSD / SSD | Client-side / server-side decorations |
| shm / dmabuf | Buffers in shared CPU memory / buffers in GPU memory passed as file descriptors |
| DRM / KMS | Linux kernel graphics: device access / modesetting (choosing resolution, showing a buffer) |
| CRTC, connector, plane | KMS parts: scan-out engine, physical port (HDMI, DP), image layer the CRTC blends |
| Page flip / vblank | Swapping the displayed buffer / the moment between refreshes when that is safe |
| GBM / EGL | Allocating GPU buffers / binding OpenGL ES to them |
| libinput | Library that turns raw evdev input into pointer, keyboard and gesture events |
| libseat / logind / seatd | Services that grant a user process access to DRM and input devices without root |
| calloop | The callback-based event loop Smithay is built around |
| XWayland | An X server that runs as a Wayland client, so X11 apps work |
| D-Bus session bus | The per-login message bus desktop apps use to find and talk to each other |
| Activation environment | Environment variables the bus gives to services it starts on demand |
| Portal | `xdg-desktop-portal`: D-Bus services for file choosers, screenshots, settings, used by sandboxed and modern apps |
| WIT | WebAssembly Interface Types: the language for defining WASM component APIs |

### Sources

- [Smithay repository and README](https://github.com/Smithay/smithay) — features, system dependencies, anvil/smallvil, compositors using it; [getting started guide](https://github.com/Smithay/smithay/blob/master/GETTING_STARTED.md)
- [smithay 0.7.0 on docs.rs](https://docs.rs/crate/smithay/latest) — latest release, published 2025-06-24
- [Smithay feature flags](https://docs.rs/crate/smithay/latest/features)
- [Guix bug 52031](https://issues.guix.gnu.org/52031) — gnome-terminal fails under sway until `WAYLAND_DISPLAY` is in the D-Bus activation environment
- [The Wayland Protocol (book)](https://wayland-book.com/) by Drew DeVault — the best free introduction; read chapters 1–10 alongside M0–M2

Other figures in this doc (protocol module names, frame budgets, app behaviour) come from general knowledge of the Wayland ecosystem and should be checked against the Smithay revision we pin.
