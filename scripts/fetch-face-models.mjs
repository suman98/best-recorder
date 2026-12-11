#!/usr/bin/env node
// Downloads the MediaPipe face and hand models (ONNX) used for real-time face and hand
// tracking into src-tauri/resources/face/, where Tauri bundles them as app resources. Every
// archive and every extracted file is verified against pinned SHA-256 checksums.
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

const ARCHIVES = [
  {
    // MediaPipe BlazeFace + Face Mesh.
    url: "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/mediapipe_face/releases/v0.68.0/mediapipe_face-onnx-float.zip",
    sha256: "06ffe2fa298f66dda229e814614ea13225d68a7d716032e892791c5ef5210308",
    files: {
      "face_detector.onnx": "d78285830ce163dda791e97239e3c25d40b770d895a896c01a7aa4d6b45d658b",
      "face_detector.data": "b3be3dc416cc2935ecb89564601bdb47903bdc88b67ed2b1652ac606956442e3",
      "face_landmark_detector.onnx": "5eeac9a0871ccfbcf7fe1102e992800a45a0cc685d516c47d7f38e95284433d3",
      "face_landmark_detector.data": "7b4be428f66b16768aecb31954848ec9512eb444f13eaf6fc4690acc981d9732",
    },
  },
  {
    // MediaPipe palm detection + hand landmarks (21 points per hand).
    url: "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/mediapipe_hand/releases/v0.68.0/mediapipe_hand-onnx-float.zip",
    sha256: "0b58328e8c0c02495e6830ff2f52059bfe07c51cc643395517c79548e08b4f66",
    files: {
      "hand_detector.onnx": "72e3133b7959527f1bfeeb5b6d81c07ddbe79095b238e1ea1255a99cabd4a026",
      "hand_detector.data": "116f4623d963576ce8ebbd27c0293200c4a09fd4bfc083ec97bf34f8f01e0807",
      "hand_landmark_detector.onnx": "902a16b5712976de5a0ac5b01460f05bf00e821e0224057576686e99adfaea70",
      "hand_landmark_detector.data": "5fed69d3a023cf60f8a385c6f884a92b0b96fd939c41bb5182dcd9657f76094f",
    },
  },
];

const log = (msg) => console.log(`[face-models] ${msg}`);
const sha256 = (buf) => createHash("sha256").update(buf).digest("hex");

function installed(archive) {
  return Object.entries(archive.files).every(([name, hash]) => {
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

async function fetchArchive(archive) {
  log(`downloading ${archive.url}`);
  const res = await fetch(archive.url, { redirect: "follow" });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const zip = Buffer.from(await res.arrayBuffer());
  const got = sha256(zip);
  if (got !== archive.sha256) throw new Error(`archive checksum mismatch: expected ${archive.sha256}, got ${got}`);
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
    for (const [name, hash] of Object.entries(archive.files)) {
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
}

async function main() {
  const missing = ARCHIVES.filter((a) => force || !installed(a));
  if (missing.length === 0) {
    log(`models present and verified in ${outDir}`);
    return;
  }
  if (checkOnly) {
    console.error(`[face-models] missing or modified models in ${outDir}; run: node scripts/fetch-face-models.mjs`);
    process.exit(1);
  }
  for (const a of missing) await fetchArchive(a);
  log(`installed into ${outDir}`);
}

main().catch((e) => {
  console.error(`[face-models] ${e.message}`);
  process.exit(1);
});
