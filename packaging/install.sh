#!/bin/sh
# Installs restroke from this release archive into ~/.local (or $PREFIX).
set -eu
PREFIX="${PREFIX:-$HOME/.local}"
cd "$(dirname "$0")"

install -Dm755 bin/restroke "$PREFIX/bin/restroke"
install -Dm755 bin/restroke-gui "$PREFIX/bin/restroke-gui"
install -Dm644 share/restroke-gui.desktop "$PREFIX/share/applications/restroke-gui.desktop"
install -Dm644 share/restroke-gui.svg "$PREFIX/share/icons/hicolor/scalable/apps/restroke-gui.svg"

echo "Installed restroke and restroke-gui to $PREFIX/bin."
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) echo "Note: $PREFIX/bin is not on your PATH." ;;
esac
cat <<MSG

restroke needs permission to read mice and create virtual input devices.
Install the udev rule (once, needs sudo):

    sudo cp udev/70-restroke.rules /etc/udev/rules.d/
    sudo udevadm control --reload && sudo udevadm trigger

For touchpad gestures also udev/71-restroke-touchpad.rules. Then run
\`restroke doctor\` to check the setup, and \`restroke run\` to start.
MSG
