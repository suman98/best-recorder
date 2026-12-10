#!/usr/bin/env node
// Downloads the MediaPipe face models (ONNX) used for real-time face tracking into
// src-tauri/resources/face/, where Tauri bundles them as app resources. The archive and every
// extracted file are verified against pinned SHA-256 checksums.
//
//   node scripts/fetch-face-models.mjs           # download if missing or wrong
//   node scripts/fetch-face-models.mjs --check   # only verify what is installed
//   node scripts/fetch-face-models.mjs --force   # re-download

import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const outDir = join(root, "src-tauri", "resources", "face");
const args = process.argv.slice(2);
const force = args.includes("--force");
const checkOnly = args.includes("--check");

const ARCHIVE = {
  url: "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/mediapipe_face/releases/v0.68.0/mediapipe_face-onnx-float.zip",
  sha256: "06ffe2fa298f66dda229e814614ea13225d68a7d716032e892791c5ef5210308",
};
const FILES = {
  "face_detector.onnx": "d78285830ce163dda791e97239e3c25d40b770d895a896c01a7aa4d6b45d658b",
  "face_detector.data": "b3be3dc416cc2935ecb89564601bdb47903bdc88b67ed2b1652ac606956442e3",
  "face_landmark_detector.onnx": "5eeac9a0871ccfbcf7fe1102e992800a45a0cc685d516c47d7f38e95284433d3",
  "face_landmark_detector.data": "7b4be428f66b16768aecb31954848ec9512eb444f13eaf6fc4690acc981d9732",
};

const log = (msg) => console.log(`[face-models] ${msg}`);
const sha256 = (buf) => createHash("sha256").update(buf).digest("hex");

function installed() {
  return Object.entries(FILES).every(([name, hash]) => {
    const p = join(outDir, name);
    return existsSync(p) && sha256(readFileSync(p)) === hash;
  });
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

async function main() {
  if (!force && installed()) {
    log(`models present and verified in ${outDir}`);
    return;
  }
  if (checkOnly) {
    console.error(`[face-models] missing or modified models in ${outDir}; run: node scripts/fetch-face-models.mjs`);
    process.exit(1);
  }
  log(`downloading ${ARCHIVE.url}`);
  const res = await fetch(ARCHIVE.url, { redirect: "follow" });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const zip = Buffer.from(await res.arrayBuffer());
  const got = sha256(zip);
  if (got !== ARCHIVE.sha256) throw new Error(`archive checksum mismatch: expected ${ARCHIVE.sha256}, got ${got}`);
  log("archive sha256 ok");
  const work = mkdtempSync(join(tmpdir(), "mero-face-"));
  try {
    const zipPath = join(work, "models.zip");
    writeFileSync(zipPath, zip);
    const extract = join(work, "x");
    mkdirSync(extract);
    // `tar` reads zip archives on Windows 10+, macOS (bsdtar) and most Linux systems.
    try {
      execFileSync("tar", ["-xf", zipPath, "-C", extract], { stdio: "inherit" });
    } catch {
      execFileSync("unzip", ["-q", zipPath, "-d", extract], { stdio: "inherit" });
    }
    mkdirSync(outDir, { recursive: true });
    for (const [name, hash] of Object.entries(FILES)) {
      const src = findFile(extract, name);
      if (!src) throw new Error(`${name} not found in the archive`);
      const actual = sha256(readFileSync(src));
      if (actual !== hash) throw new Error(`checksum mismatch for ${name}: expected ${hash}, got ${actual}`);
      copyFileSync(src, join(outDir, name));
      log(`${name}: sha256 ok`);
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  log(`installed into ${outDir}`);
}

main().catch((e) => {
  console.error(`[face-models] ${e.message}`);
  process.exit(1);
});
