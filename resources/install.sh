#!/bin/sh
# Installs Waycore so a login manager can start it. Run from the repository:
#
#   cargo build --release
#   sudo resources/install.sh            # PREFIX=/usr/local by default
#
# Installs:
#   $PREFIX/bin/waycore, $PREFIX/bin/waycorectl, $PREFIX/bin/waycore-session
#   /usr/share/wayland-sessions/waycore.desktop   (where GDM/SDDM look)
#   /usr/lib/systemd/user/waycore-session.target  (only if systemd is present)
#
# Uninstall by deleting those files.
set -eu

PREFIX="${PREFIX:-/usr/local}"
here="$(cd "$(dirname "$0")" && pwd)"
target="$here/../target/release"

for bin in waycore waycorectl; do
    if [ ! -x "$target/$bin" ]; then
        echo "missing $target/$bin; run: cargo build --release --workspace" >&2
        exit 1
    fi
done

install -Dm755 "$target/waycore" "$PREFIX/bin/waycore"
install -Dm755 "$target/waycorectl" "$PREFIX/bin/waycorectl"
install -Dm755 "$here/waycore-session" "$PREFIX/bin/waycore-session"

# The wrapper calls `waycore`; point it at the installed one in case
# $PREFIX/bin isn't on the login manager's PATH.
sed -i "s|^exec waycore |exec $PREFIX/bin/waycore |" "$PREFIX/bin/waycore-session"

install -Dm644 "$here/waycore.desktop" /usr/share/wayland-sessions/waycore.desktop
sed -i "s|^Exec=.*|Exec=$PREFIX/bin/waycore-session|" /usr/share/wayland-sessions/waycore.desktop

if [ -d /usr/lib/systemd/user ]; then
    install -Dm644 "$here/waycore-session.target" /usr/lib/systemd/user/waycore-session.target
fi

echo "Installed. Log out and pick \"Waycore\" in your login manager,"
echo "or run waycore-session from a TTY."
