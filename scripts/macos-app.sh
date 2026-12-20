#!/bin/sh
# Wraps the release build in RustSDR.app so macOS shows "RustSDR" in the Dock and app switcher
# (a bare binary shows its file name, sdr-app). Usage: scripts/macos-app.sh, then open the app.
set -eu
cd "$(dirname "$0")/.."
cargo build --release -p sdr-app
app=target/release/RustSDR.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp assets/icons/macos/rustsdr.icns "$app/Contents/Resources/rustsdr.icns"
# A fresh file, not an overwrite: macOS caches a binary's signature per file and kills the app
# ("Code Signature Invalid") when the old one's bytes change under it.
rm -f "$app/Contents/MacOS/RustSDR"
cp target/release/sdr-app "$app/Contents/MacOS/RustSDR"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>RustSDR</string>
  <key>CFBundleDisplayName</key><string>RustSDR</string>
  <key>CFBundleExecutable</key><string>RustSDR</string>
  <key>CFBundleIconFile</key><string>rustsdr</string>
  <key>CFBundleIdentifier</key><string>org.rustsdr.app</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version:-0.1.0}</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSBluetoothAlwaysUsageDescription</key><string>RustSDR lists nearby Bluetooth devices (drones, trackers) when you start that scan. Receive only.</string>
  <key>NSLocationUsageDescription</key><string>RustSDR reads nearby Wi-Fi network names and signal levels for the Band monitor; your location is not used or stored.</string>
  <key>NSLocationWhenInUseUsageDescription</key><string>RustSDR reads nearby Wi-Fi network names and signal levels for the Band monitor; your location is not used or stored.</string>
</dict>
</plist>
EOF
# Sign the whole bundle (ad hoc) after the Info.plist is written, so the signature covers it.
codesign --force --deep -s - "$app" 2>/dev/null || true
echo "Built $app — start it with: open $app"
