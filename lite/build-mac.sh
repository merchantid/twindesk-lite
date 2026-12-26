#!/bin/sh
# TwinDesk Lite. GPL-3.0, see LICENSE. Builds out/TwinDesk Lite.app (./build-mac.sh [arm64|x64|universal]).
# No Dock icon (LSUIElement): Lite lives in the settings page in the browser. Opening the app again
# only opens that page (main.rs, only_one).
set -e
cd "$(dirname "$0")"
ARCH=${1:-$(uname -m)}
case "$ARCH" in
  x86_64|x64) TARGETS="x86_64-apple-darwin" ;;
  arm64|aarch64) TARGETS="aarch64-apple-darwin" ;;
  universal) TARGETS="aarch64-apple-darwin x86_64-apple-darwin" ;;
  *) echo "Error: unsupported architecture '$ARCH' (use arm64, x64 or universal)." >&2; exit 2 ;;
esac
VER=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP="out/TwinDesk Lite.app"

for t in $TARGETS; do
  rustup target add "$t" >/dev/null 2>&1 || true
  MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --target "$t"
done

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
# shellcheck disable=SC2086
set -- $TARGETS
if [ $# -gt 1 ]; then
  lipo -create -output "$APP/Contents/MacOS/TwinDeskLite" $(for t in "$@"; do printf 'target/%s/release/twindesk-lite ' "$t"; done)
else
  cp "target/$1/release/twindesk-lite" "$APP/Contents/MacOS/TwinDeskLite"
fi
cp ../shared/icon/teindesk-dark.icns "$APP/Contents/Resources/TwinDeskLite.icns"
# The settings page stays a file of its own, read when the browser asks for it (web.rs: ui_page).
mkdir -p "$APP/Contents/Resources/ui"
cp ui/index.html "$APP/Contents/Resources/ui/index.html"
printf 'APPL????' > "$APP/Contents/PkgInfo"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>org.twindesk.lite</string>
  <key>CFBundleName</key><string>TwinDesk Lite</string>
  <key>CFBundleDisplayName</key><string>TwinDesk Lite</string>
  <key>CFBundleExecutable</key><string>TwinDeskLite</string>
  <key>CFBundleIconFile</key><string>TwinDeskLite</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VER</string>
  <key>CFBundleVersion</key><string>$VER</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHumanReadableCopyright</key><string>GPL-3.0. Based on TwinDesk, (C) 2026 inukaasith.</string>
  <key>NSLocalNetworkUsageDescription</key><string>TwinDesk Lite finds and connects to your other computer on the local network.</string>
</dict></plist>
PLIST

# macOS keeps Accessibility and Input Monitoring per signature, so the same certificate every time
# means the person allows Lite once, not after every update. ../mac/scripts/signing-identity.sh makes
# it in ~/.twindesk-signing (keep a backup); MAC_IDENTITY (a Developer ID) wins for releases.
if [ -n "$MAC_IDENTITY" ]; then
  codesign --force --options runtime --timestamp --sign "$MAC_IDENTITY" "$APP"
  echo "signed with Developer ID: $MAC_IDENTITY"
elif KC=$(../mac/scripts/signing-identity.sh 2>/dev/null) \
  && { security list-keychains -d user | grep -qF "$KC" || eval "security list-keychains -d user -s \"$KC\" $(security list-keychains -d user | tr '\n' ' ')"; } \
  && codesign --force --keychain "$KC" --sign "TwinDesk Self-Signed" "$APP" 2>/dev/null; then
  echo "signed with the local self-signed certificate"
else
  echo "note: signing ad-hoc: the permissions have to be given again after every update" >&2
  codesign --force --sign - "$APP"
fi
codesign -dr - "$APP" 2>&1 | grep designated
echo "built lite/$APP"
