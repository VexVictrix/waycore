#!/bin/sh
# Installs Waydesk so a login manager can start it. Run from the repository:
#
#   resources/build-plugins.sh
#   cargo build --release --workspace
#   sudo resources/install.sh            # PREFIX=/usr/local by default
#
# Installs:
#   $PREFIX/bin/waydesk, $PREFIX/bin/waycorectl, $PREFIX/bin/waydesk-session
#   /usr/share/wayland-sessions/waydesk.desktop   (where GDM/SDDM look)
#   /usr/lib/systemd/user/waydesk-session.target  (only if systemd is present)
#
# Uninstall by deleting those files.
set -eu

PREFIX="${PREFIX:-/usr/local}"
here="$(cd "$(dirname "$0")" && pwd)"
target="$here/../target/release"

for bin in waydesk waycorectl; do
    if [ ! -x "$target/$bin" ]; then
        echo "missing $target/$bin; run: cargo build --release --workspace" >&2
        exit 1
    fi
done

for plugin in floating cascade deco-basic keybinds; do
    if [ ! -f "$here/../target/plugins/$plugin.wasm" ]; then
        echo "missing $plugin.wasm; run: resources/build-plugins.sh" >&2
        exit 1
    fi
done
for plugin in floating cascade deco-basic keybinds; do
    install -Dm644 "$here/../target/plugins/$plugin.wasm" "$PREFIX/share/waycore/plugins/$plugin.wasm"
done

install -Dm755 "$target/waydesk" "$PREFIX/bin/waydesk"
install -Dm755 "$target/waycorectl" "$PREFIX/bin/waycorectl"
install -Dm755 "$here/waydesk-session" "$PREFIX/bin/waydesk-session"

# The wrapper calls `waydesk`; point it at the installed one in case
# $PREFIX/bin isn't on the login manager's PATH.
sed -i "s|^exec waydesk |exec $PREFIX/bin/waydesk |" "$PREFIX/bin/waydesk-session"

install -Dm644 "$here/waydesk.desktop" /usr/share/wayland-sessions/waydesk.desktop
sed -i "s|^Exec=.*|Exec=$PREFIX/bin/waydesk-session|" /usr/share/wayland-sessions/waydesk.desktop

if [ -d /usr/lib/systemd/user ]; then
    install -Dm644 "$here/waydesk-session.target" /usr/lib/systemd/user/waydesk-session.target
fi

echo "Installed. Log out and pick \"Waydesk\" in your login manager,"
echo "or run waydesk-session from a TTY."
