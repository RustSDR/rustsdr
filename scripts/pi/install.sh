#!/bin/sh
# Installs rustsdr-node as a service on a Raspberry Pi (or any systemd Linux).
# Usage: ./install.sh [path/to/rustsdr-node]   (default: ./rustsdr-node, else target/release/rustsdr-node)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin=${1:-}
[ -n "$bin" ] || for b in ./rustsdr-node "$here/../../target/release/rustsdr-node"; do [ -x "$b" ] && bin=$b && break; done
[ -n "$bin" ] && [ -x "$bin" ] || { echo "rustsdr-node binary not found; build it first: cargo build --release -p sdr-node" >&2; exit 1; }
user=${SUDO_USER:-$(id -un)}
home=$(getent passwd "$user" | cut -d: -f6)

sudo install -m 0755 "$bin" /usr/local/bin/rustsdr-node
sudo install -m 0644 "$here/99-rustsdr.rules" /etc/udev/rules.d/99-rustsdr.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
getent group plugdev >/dev/null || sudo groupadd plugdev
sudo usermod -aG plugdev "$user"
# Create the pairing code as the service user, before the service runs.
sudo -u "$user" /usr/local/bin/rustsdr-node --show-code >/dev/null
sed "s#@USER@#$user#; s#@HOME@#$home#" "$here/rustsdr-node.service" | sudo tee /etc/systemd/system/rustsdr-node.service >/dev/null
# Logs in RAM, so the SD card is not worn by them (they are gone after a reboot):
# undo with `sudo rm /etc/systemd/journald.conf.d/rustsdr-ram.conf`.
sudo mkdir -p /etc/systemd/journald.conf.d
printf '[Journal]\nStorage=volatile\nRuntimeMaxUse=32M\n' | sudo tee /etc/systemd/journald.conf.d/rustsdr-ram.conf >/dev/null
sudo systemctl restart systemd-journald
# The board's hardware watchdog restarts a Pi that hangs altogether.
if [ -e /dev/watchdog ]; then
  sudo mkdir -p /etc/systemd/system.conf.d
  printf '[Manager]\nRuntimeWatchdogSec=15\n' | sudo tee /etc/systemd/system.conf.d/rustsdr-watchdog.conf >/dev/null
  sudo systemctl daemon-reexec
fi
sudo systemctl daemon-reload
sudo systemctl enable --now rustsdr-node
echo
echo "rustsdr-node is running. Radios it sees:"
sudo -u "$user" /usr/local/bin/rustsdr-node --devices || true
echo
echo "Pairing code (RustSDR asks for it once): $(sudo -u "$user" /usr/local/bin/rustsdr-node --show-code)"
echo "Logs: journalctl -u rustsdr-node -f"
