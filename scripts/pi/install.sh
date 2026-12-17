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
sudo systemctl daemon-reload
sudo systemctl enable --now rustsdr-node
echo
echo "rustsdr-node is running. Radios it sees:"
sudo -u "$user" /usr/local/bin/rustsdr-node --devices || true
echo
echo "Pairing code (RustSDR asks for it once): $(sudo -u "$user" /usr/local/bin/rustsdr-node --show-code)"
echo "Logs: journalctl -u rustsdr-node -f"
