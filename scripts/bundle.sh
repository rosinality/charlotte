#!/usr/bin/env bash
# Builds dist/Charlotte.app. --install also copies it to ~/Applications and
# (re)launches it.
#
# A stable signing identity keeps the Accessibility permission and Keychain
# access across rebuilds. Override with CHARLOTTE_SIGN_IDENTITY; otherwise the
# first Apple Development certificate is used, or ad-hoc signing as a last
# resort (macOS then asks for Accessibility again after every rebuild).
set -euo pipefail
cd "$(dirname "$0")/.."

APP="dist/Charlotte.app"
ID="com.rosinality.charlotte"

cargo build --release
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/charlotte "$APP/Contents/MacOS/charlotte"
# The icon (scripts/make-icon.sh builds it): Assets.car for macOS 26, the
# .icns before that.
cp assets/icon/Assets.car assets/icon/charlotte.icns "$APP/Contents/Resources/"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Charlotte</string>
    <key>CFBundleDisplayName</key><string>Charlotte</string>
    <key>CFBundleIdentifier</key><string>$ID</string>
    <key>CFBundleExecutable</key><string>charlotte</string>
    <key>CFBundleIconFile</key><string>charlotte</string>
    <key>CFBundleIconName</key><string>AppIcon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSMinimumSystemVersion</key><string>14.0</string>
    <!-- No Dock icon, no menu bar. -->
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
    <!-- Empty Trash and Toggle Dark Mode script Finder and System Events. -->
    <key>NSAppleEventsUsageDescription</key><string>Charlotte runs Empty Trash in Finder and Toggle Dark Mode in System Events when you choose them.</string>
</dict>
</plist>
PLIST

IDENTITY="${CHARLOTTE_SIGN_IDENTITY:-$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/ { print $2; exit }')}"
if [[ -z "$IDENTITY" ]]; then
    echo "warning: no Apple Development certificate found; signing ad hoc." >&2
    IDENTITY="-"
fi
# Hardened runtime: no injected libraries (DYLD_INSERT_LIBRARIES) or
# debugger attach, so a provider that trusts this signature (lisette) is
# talking to Charlotte's own code.
ENTITLEMENTS="$(mktemp -t charlotte-entitlements)"
cat > "$ENTITLEMENTS" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
    <key>com.apple.security.automation.apple-events</key><true/>
</dict></plist>
XML
if [[ "$IDENTITY" == "-" ]]; then
    codesign --force --sign - --identifier "$ID" "$APP"
else
    codesign --force --sign "$IDENTITY" --identifier "$ID" --options runtime --entitlements "$ENTITLEMENTS" "$APP"
fi
rm -f "$ENTITLEMENTS"
echo "Built $APP"

if [[ "${1:-}" == "--install" ]]; then
    # Wait for the old instance to exit, or it may still hold the hotkeys.
    if pkill -x charlotte; then
        while pgrep -x charlotte > /dev/null; do sleep 0.1; done
    fi
    mkdir -p ~/Applications
    rm -rf ~/Applications/Charlotte.app
    cp -R "$APP" ~/Applications/Charlotte.app
    open ~/Applications/Charlotte.app
    echo "Installed and launched ~/Applications/Charlotte.app"
fi
