#!/bin/sh
# Re-sign a locally built MyEasyRecorderDev.app ad-hoc, with a designated requirement based on the
# bundle identifier instead of the per-build code hash. macOS privacy permissions (Screen
# Recording, Camera, Microphone) then survive rebuilds during development.
set -e
APP="${1:-src-tauri/target/debug/bundle/macos/MyEasyRecorderDev.app}"
PLIST="$APP/Contents/Info.plist"
MAIN_BIN="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$PLIST")"
BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$PLIST")"
# Bundled helper tools (ffmpeg/ffprobe sidecars) are signed first, then the app seals them.
for bin in "$APP"/Contents/MacOS/*; do
  [ "$(basename "$bin")" = "$MAIN_BIN" ] && continue
  codesign --force --sign - "$bin"
done
codesign --force --sign - \
  --entitlements src-tauri/Entitlements.plist \
  -r="designated => identifier \"$BUNDLE_ID\"" \
  "$APP"
codesign -d -r- "$APP" 2>&1 | grep designated
