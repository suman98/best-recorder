#!/bin/sh
# Compile and test the Rust side for Linux inside Docker (Debian, x86_64 or arm64 to match the
# host). Requires a running Docker daemon. The frontend must be built once (`pnpm build`)
# because tauri embeds ../dist at compile time.
set -e
cd "$(dirname "$0")/.."
[ -d dist ] || pnpm build
docker run --rm \
  -v "$PWD":/src -w /src \
  -v mero-cargo-registry:/usr/local/cargo/registry \
  -e CARGO_TARGET_DIR=/src/src-tauri/target/linux-docker \
  rust:1-bookworm sh -c '
    apt-get update -qq &&
    apt-get install -y -qq libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
      libasound2-dev libpipewire-0.3-dev libspa-0.2-dev libxcb1-dev libxrandr-dev libdbus-1-dev \
      libwayland-dev libgbm-dev libegl1-mesa-dev libv4l-dev clang nasm ffmpeg >/dev/null &&
    cargo test --manifest-path src-tauri/Cargo.toml
  '
