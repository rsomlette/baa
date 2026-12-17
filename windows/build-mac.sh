#!/bin/zsh
# Builds the tray app around baa-core as ~/Applications/Baa Next.app and opens it.
# It sits next to the Swift menu bar app (Baa.app) and leaves that one alone.
set -e
cd "${0:A:h}"
(cd ../core && cargo build --release)
# custom-protocol embeds ../ui in the binary; `cargo tauri build` would set it for us.
(cd src-tauri && cargo build --release --features tauri/custom-protocol)

APP="$HOME/Applications/Baa Next.app"
/usr/bin/pkill -TERM -u "$(id -u)" -f "$APP/Contents/MacOS/" || true
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS"
cp src-tauri/target/release/baa-windows ../core/target/release/baa-core "$APP/Contents/MacOS/"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>baa-windows</string>
  <key>CFBundleIdentifier</key><string>app.baa.monitor</string>
  <key>CFBundleName</key><string>Baa Next</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>LSUIElement</key><true/>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
</dict></plist>
PLIST
codesign --force --deep -s - "$APP"
open "$APP"
echo "built $APP"
