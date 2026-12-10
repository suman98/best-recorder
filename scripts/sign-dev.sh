#!/bin/sh
# Re-sign a locally built Mero Recorder.app ad-hoc, with a designated requirement based on the
# bundle identifier instead of the per-build code hash. macOS privacy permissions (Screen
# Recording, Camera, Microphone) then survive rebuilds during development.
set -e
APP="${1:-src-tauri/target/debug/bundle/macos/Mero Recorder.app}"
# Bundled helper tools (ffmpeg/ffprobe sidecars) are signed first, then the app seals them.
for bin in "$APP"/Contents/MacOS/*; do
  [ "$(basename "$bin")" = "mero-recorder" ] && continue
  codesign --force --sign - "$bin"
done
codesign --force --sign - \
  --entitlements src-tauri/Entitlements.plist \
  -r='designated => identifier "com.mero.recorder"' \
  "$APP"
codesign -d -r- "$APP" 2>&1 | grep designated
