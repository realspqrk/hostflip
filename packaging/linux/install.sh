#!/bin/sh
# Hostflip for Linux: install or update for the current user.
#   ./install.sh                 binary to ~/.local/bin, udev rule (sudo), start at login
#   ./install.sh --no-autostart  same without the login entry
#   ./install.sh --uninstall     remove all of it (settings and logs stay)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin_dir=${XDG_BIN_HOME:-$HOME/.local/bin}
bin=$bin_dir/hostflip
apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
icon=${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/256x256/apps/hostflip.png
rule=/etc/udev/rules.d/70-hostflip.rules
unit=hostflip.service

as_root() { if [ "$(id -u)" -eq 0 ]; then "$@"; else sudo "$@"; fi; }

install_rule() {
	if cmp -s "$here/70-hostflip.rules" "$rule"; then return; fi
	echo "Installing $rule (sudo)"
	as_root install -Dm644 "$here/70-hostflip.rules" "$rule"
	as_root udevadm control --reload
	as_root udevadm trigger --subsystem-match=hidraw --action=change
}

do_install() {
	autostart=$1
	if [ "$(id -u)" -eq 0 ]; then
		echo "Run as your user, not root (sudo is asked for the udev rule only)." >&2
		exit 1
	fi
	install -Dm755 "$here/hostflip" "$bin"
	install_rule
	install -Dm644 "$here/hostflip.png" "$icon"
	mkdir -p "$apps"
	cat >"$apps/hostflip.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Hostflip
Comment=Mouse follows the keyboard's Easy-Switch
Exec="$bin" tray
Icon=hostflip
Terminal=false
Categories=Utility;
DESKTOP
	if [ "$autostart" = yes ]; then
		"$bin" autostart enable
		systemctl --user restart "$unit" # picks up a replaced binary
	elif systemctl --user -q is-active "$unit" 2>/dev/null; then
		systemctl --user restart "$unit"
	fi
	"$bin" --version
	case ":$PATH:" in
	*":$bin_dir:"*) ;;
	*) echo "Note: $bin_dir is not in PATH." ;;
	esac
	echo "Done. Check: hostflip status"
}

do_uninstall() {
	if [ -x "$bin" ]; then "$bin" autostart disable || true; fi
	rm -f "$bin" "$apps/hostflip.desktop" "$icon"
	if [ -e "$rule" ]; then
		echo "Removing $rule (sudo)"
		as_root rm -f "$rule"
		as_root udevadm control --reload
	fi
	echo "Removed. Settings, log and device cache stay in ~/.config/hostflip and ~/.local/state/hostflip."
}

case "${1:-}" in
"") do_install yes ;;
--no-autostart) do_install no ;;
--uninstall) do_uninstall ;;
*)
	echo "usage: $0 [--no-autostart | --uninstall]" >&2
	exit 2
	;;
esac
