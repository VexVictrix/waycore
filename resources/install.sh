#!/bin/sh
# Installs Proxima so a login manager can start it. Run from the repository:
#
#   cargo build --release
#   sudo resources/install.sh            # PREFIX=/usr/local by default
#
# Installs:
#   $PREFIX/bin/proxima, $PREFIX/bin/proximactl, $PREFIX/bin/proxima-session
#   /usr/share/wayland-sessions/proxima.desktop   (where GDM/SDDM look)
#   /usr/lib/systemd/user/proxima-session.target  (only if systemd is present)
#
# Uninstall by deleting those files.
set -eu

PREFIX="${PREFIX:-/usr/local}"
here="$(cd "$(dirname "$0")" && pwd)"
target="$here/../target/release"

for bin in proxima proximactl; do
    if [ ! -x "$target/$bin" ]; then
        echo "missing $target/$bin; run: cargo build --release --workspace" >&2
        exit 1
    fi
done

install -Dm755 "$target/proxima" "$PREFIX/bin/proxima"
install -Dm755 "$target/proximactl" "$PREFIX/bin/proximactl"
install -Dm755 "$here/proxima-session" "$PREFIX/bin/proxima-session"

# The wrapper calls `proxima`; point it at the installed one in case
# $PREFIX/bin isn't on the login manager's PATH.
sed -i "s|^exec proxima |exec $PREFIX/bin/proxima |" "$PREFIX/bin/proxima-session"

install -Dm644 "$here/proxima.desktop" /usr/share/wayland-sessions/proxima.desktop
sed -i "s|^Exec=.*|Exec=$PREFIX/bin/proxima-session|" /usr/share/wayland-sessions/proxima.desktop

if [ -d /usr/lib/systemd/user ]; then
    install -Dm644 "$here/proxima-session.target" /usr/lib/systemd/user/proxima-session.target
fi

echo "Installed. Log out and pick \"Proxima\" in your login manager,"
echo "or run proxima-session from a TTY."
