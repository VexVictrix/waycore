# Waycore

Waycore (formerly Proxima) is a modular, permissive Wayland compositor in Rust, built on Smithay. It aims to be a foundation other desktop environments build on; the repository includes Waydesk (`waydesk/`) as an example implementation for testing. The full design and milestone plan is in `docs/DESIGN.md`. Read it before starting a milestone, and keep it current when a decision changes.

## About the developer

Jaden is new to Wayland and low-level display protocols. When you introduce a concept (a protocol, a Smithay type, a DRM/KMS detail), explain it briefly in plain words, in chat or in a short doc comment. Prefer small, runnable steps over large drops of code.

## Decided (see DESIGN.md section 12)

- Smithay: a pinned git revision of `master`, not crates.io. Bump it deliberately, in its own commit.
- Config: TOML (`serde` + `toml`). No embedded scripting language.
- License: dual MIT / Apache-2.0.
- Default window management: floating (`wm-floating` plugin).
- XWayland: part of the MVP (milestone M5).
- Runtime plugins are WASM components (`wasmtime` + WIT). Build the bundled components with `resources/build-plugins.sh`.
- Optional webview shell: `waycore-webview` hosts desktop/taskbar HTML in a separate GTK/WebKit client. See `docs/WEBVIEW.md`; never run its GTK loop inside the compositor.
- Shell: Waydesk, Jaden's desktop, built on his graphics library Purple / purple-gfx (winit, vello, wgpu), possibly with some GTK4. Waycore holds no graphics-API-specific code outside its renderer backends, and only provides protocols (layer-shell, foreign-toplevel, later `waycore_shell_v1`). Waybar and fuzzel are for testing only.
- Permissions: fully open. Every global goes to every client, but keep the filtering hooks in the design.
- Renderer: Smithay's `GlesRenderer` for the MVP. wgpu is a post-MVP research track.
- Init systems: support both systemd and seatd/elogind. The systemd session target is optional.
- Middle-click paste: off by default. Create the `zwp_primary_selection` global only when `primary_selection = true` is set in config, and bridge XWayland's PRIMARY selection only then too.

## Architecture rules

- Waycore is a library first. Desktops ship their own binary through `waycore_core::Builder` and a `Desktop` (id, name, config defaults); see DESIGN.md section 6, "Building a desktop on Waycore". Never hard-code "waycore" in paths, unit names or environment values: take them from `Desktop`. The IPC socket and `WAYCORE_SOCKET` stay Waycore-named on purpose.

- Mechanism in the core, policy in plugins. Built-in behaviour (the window manager, decorations, keybinds) ships as plugins on the public API.
- Everything is a `Command`. Keybindings, IPC, D-Bus and plugins all go through the same enum.
- `waycore-api` must not depend on `smithay`. Plugins see `WindowId`s and snapshots, never Smithay types.
- A plugin panic or a misbehaving client must never crash the session: disable the plugin, or disconnect the client.
- No graphics-API-specific code outside `backend/winit.rs` and `backend/udev/`. The rest of the core is generic over `rendering::frame::WaycoreRenderer` and reaches the renderer through `Backend` methods.
- Everything runs single-threaded on the calloop event loop. Never block inside a handler or plugin hook.

## Working conventions

- Work milestone by milestone (M0 to M6 in DESIGN.md section 10), and tick off the checklist items as they land.
- Develop with the nested winit backend; `waydesk` picks it automatically inside a desktop (`--backend winit|udev` overrides). Never start the udev backend from inside the user's desktop session: it asks logind for the GPU the desktop is using. Hardware testing happens from a TTY or the login manager, by Jaden. To test D-Bus-started apps (gnome-terminal, Nautilus) nested, run `dbus-run-session cargo run`: Waycore never exports its environment to the host desktop's bus or systemd.
- Run `cargo fmt`, `cargo clippy --workspace --all-targets` and `cargo test --workspace` before committing. (`--workspace` includes `waycorectl`, which is left out of `default-members` so a bare `cargo run` starts the compositor.)
- Use `tracing` for logs, not `println!`.
- To see what a nested Waycore shows, use `waycorectl screenshot /path.png` (GNOME blocks outside screenshots). `waycorectl windows` lists windows; it finds the socket through `WAYCORE_SOCKET` or `WAYLAND_DISPLAY`. Stop a test instance with `waycorectl quit`.
- Use smallvil and anvil, in the Smithay repo, as reference code.
