#!/usr/bin/env node
// Builds the Windows installer (NSIS .exe) for x86_64-pc-windows-msvc.
//
//   npm run build:window
//
// On Windows this is a plain `tauri build`. On macOS/Linux it cross-compiles with
// cargo-xwin, which needs (once):
//   rustup target add x86_64-pc-windows-msvc
//   cargo install --locked cargo-xwin
//   brew install nsis llvm          (Linux: apt install nsis lld llvm clang)
// cargo-xwin downloads the Microsoft CRT/SDK on first run; set XWIN_ACCEPT_LICENSE=1 to
// accept its licence non-interactively.
//
// Output: src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/*-setup.exe

import { execFileSync, spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { delimiter, join } from "node:path";

const TARGET = "x86_64-pc-windows-msvc";
const isWindows = process.platform === "win32";

function has(cmd) {
  const probe = isWindows ? "where" : "which";
  return spawnSync(probe, [cmd], { stdio: "ignore" }).status === 0;
}

function fail(msg) {
  console.error(`[build:window] ${msg}`);
  process.exit(1);
}

function run(cmd, args) {
  const res = spawnSync(cmd, args, { stdio: "inherit", shell: isWindows });
  if (res.status !== 0) process.exit(res.status ?? 1);
}

const tauriArgs = [
  "tauri",
  "build",
  "--config",
  "src-tauri/tauri.bundle.conf.json",
  "--target",
  TARGET,
  "--bundles",
  "nsis",
];

if (!isWindows) {
  // Homebrew's llvm is keg-only: put lld-link / llvm-rc on PATH if it is installed.
  for (const prefix of ["/opt/homebrew/opt/llvm/bin", "/usr/local/opt/llvm/bin"]) {
    if (existsSync(prefix)) process.env.PATH = `${prefix}${delimiter}${process.env.PATH}`;
  }

  const installed = execFileSync("rustup", ["target", "list", "--installed"], { encoding: "utf8" });
  const missing = [];
  if (!installed.split("\n").includes(TARGET)) missing.push(`rustup target add ${TARGET}`);
  if (!has("cargo-xwin")) missing.push("cargo install --locked cargo-xwin");
  if (!has("makensis")) missing.push(process.platform === "darwin" ? "brew install nsis" : "apt install nsis");
  if (!has("lld-link") || !has("llvm-rc")) {
    missing.push(process.platform === "darwin" ? "brew install llvm" : "apt install lld llvm clang");
  }
  if (missing.length) fail(`cross-compiling from ${process.platform} needs:\n  ${missing.join("\n  ")}`);

  tauriArgs.push("--runner", "cargo-xwin");
}

run("node", [join("scripts", "fetch-ffmpeg.mjs"), "--target", TARGET]);
run("npx", tauriArgs);
