#!/usr/bin/env node
// Downloads static ffmpeg + ffprobe builds for a Rust target triple into
// src-tauri/binaries/{ffmpeg,ffprobe}-<triple>[.exe], where Tauri's `externalBin` bundles
// them next to the app executable. Every download is verified against the publisher's
// SHA-256 checksum before it is used.
//
//   node scripts/fetch-ffmpeg.mjs                 # host target
//   node scripts/fetch-ffmpeg.mjs --target x86_64-pc-windows-msvc
//   node scripts/fetch-ffmpeg.mjs --force         # re-download
//
// Sources (GPL builds, include libx264):
//   macOS:          https://ffmpeg.martin-riedl.de  (release channel)
//   Windows/Linux:  https://github.com/BtbN/FFmpeg-Builds (latest master)

import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "src-tauri", "binaries");
const args = process.argv.slice(2);
const force = args.includes("--force");
const ti = args.indexOf("--target");
const target = ti >= 0 ? args[ti + 1] : hostTriple();
const exe = target.includes("windows") ? ".exe" : "";

function hostTriple() {
  const out = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  return out.match(/^host: (.+)$/m)[1].trim();
}

function log(msg) {
  console.log(`[ffmpeg] ${msg}`);
}

async function get(url) {
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  return { url: res.url, body: Buffer.from(await res.arrayBuffer()) };
}

function sha256(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

function verify(buf, expected, name) {
  const actual = sha256(buf);
  if (actual !== expected.toLowerCase()) throw new Error(`checksum mismatch for ${name}: expected ${expected}, got ${actual}`);
  log(`${name}: sha256 ok`);
}

function findFile(dir, name) {
  for (const entry of readdirSync(dir)) {
    const p = join(dir, entry);
    if (statSync(p).isDirectory()) {
      const hit = findFile(p, name);
      if (hit) return hit;
    } else if (entry === name) {
      return p;
    }
  }
  return null;
}

function extract(archive, dest) {
  if (archive.endsWith(".zip")) {
    if (process.platform === "darwin") execFileSync("ditto", ["-x", "-k", archive, dest]);
    else if (process.platform === "win32") execFileSync("tar", ["-xf", archive, "-C", dest]);
    else execFileSync("unzip", ["-q", archive, "-d", dest]);
  } else {
    execFileSync("tar", ["-xJf", archive, "-C", dest]);
  }
}

function install(srcPath, name) {
  mkdirSync(outDir, { recursive: true });
  const dest = join(outDir, `${name}-${target}${exe}`);
  copyFileSync(srcPath, dest);
  chmodSync(dest, 0o755);
  log(`installed ${dest}`);
}

async function macos(arch) {
  const tmp = mkdtempSync(join(tmpdir(), "mero-ffmpeg-"));
  try {
    for (const tool of ["ffmpeg", "ffprobe"]) {
      const { url, body } = await get(`https://ffmpeg.martin-riedl.de/redirect/latest/macos/${arch}/release/${tool}.zip`);
      const sum = (await get(`${url}.sha256`)).body.toString("utf8").trim().split(/\s+/)[0];
      verify(body, sum, `${tool}.zip`);
      const archive = join(tmp, `${tool}.zip`);
      writeFileSync(archive, body);
      extract(archive, tmp);
      const bin = findFile(tmp, tool);
      if (!bin) throw new Error(`${tool} not found in archive`);
      install(bin, tool);
    }
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

async function btbn(asset) {
  const base = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest";
  const sums = (await get(`${base}/checksums.sha256`)).body.toString("utf8");
  const line = sums.split("\n").find((l) => l.trim().endsWith(asset));
  if (!line) throw new Error(`no checksum published for ${asset}`);
  const { body } = await get(`${base}/${asset}`);
  verify(body, line.trim().split(/\s+/)[0], asset);
  const tmp = mkdtempSync(join(tmpdir(), "mero-ffmpeg-"));
  try {
    const archive = join(tmp, asset);
    writeFileSync(archive, body);
    extract(archive, tmp);
    for (const tool of ["ffmpeg", "ffprobe"]) {
      const bin = findFile(tmp, `${tool}${exe}`);
      if (!bin) throw new Error(`${tool}${exe} not found in ${asset}`);
      install(bin, tool);
    }
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

const have = ["ffmpeg", "ffprobe"].every((t) => existsSync(join(outDir, `${t}-${target}${exe}`)));
if (have && !force) {
  log(`binaries for ${target} already present (use --force to re-download)`);
  process.exit(0);
}

log(`fetching ffmpeg for ${target}`);
const plans = {
  "aarch64-apple-darwin": () => macos("arm64"),
  "x86_64-apple-darwin": () => macos("amd64"),
  "x86_64-pc-windows-msvc": () => btbn("ffmpeg-master-latest-win64-gpl.zip"),
  "aarch64-pc-windows-msvc": () => btbn("ffmpeg-master-latest-winarm64-gpl.zip"),
  "x86_64-unknown-linux-gnu": () => btbn("ffmpeg-master-latest-linux64-gpl.tar.xz"),
  "aarch64-unknown-linux-gnu": () => btbn("ffmpeg-master-latest-linuxarm64-gpl.tar.xz"),
};
const plan = plans[target];
if (!plan) {
  console.error(`[ffmpeg] no prebuilt ffmpeg source configured for ${target}`);
  process.exit(1);
}
try {
  await plan();
} catch (e) {
  console.error(`[ffmpeg] ${e.message}`);
  process.exit(1);
}
