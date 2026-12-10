# MyEasyRecorder

Desktop recording studio built with **Rust + Tauri 2 + React/TypeScript**. MyEasyRecorder can:

- record your screen, a single window or a custom region;
- add a webcam overlay you can move and resize while recording, with background blur or removal;
- record portrait or square social video that follows the mouse pointer;
- record in checkpoints, TikTok-style: every pause saves a separate clip, which you can trim, reorder or delete before exporting an MP4;
- change a checkpoint's layout after recording (move or resize the camera, switch to split, change the background), re-rendered from its source tracks.

## Quick start

Requirements: Rust (stable), Node 20+ and pnpm. For development you also need **FFmpeg** on your PATH (`brew install ffmpeg`), or `MERO_FFMPEG` / `MERO_FFPROBE` pointing at the binaries.

```sh
pnpm install
pnpm tauri dev                 # development (uses the ffmpeg on your PATH)
pnpm bundle                    # release bundle with ffmpeg + ffprobe included
```

`pnpm bundle` runs `scripts/fetch-ffmpeg.mjs` and then `tauri build --config src-tauri/tauri.bundle.conf.json`. The script downloads static ffmpeg/ffprobe for the build target into `src-tauri/binaries/` and checks each download against the publisher's SHA-256 before using it. The sources are [martin-riedl.de](https://ffmpeg.martin-riedl.de) for macOS and [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds) for Windows and Linux. Tauri places them next to the app executable, and the app prefers them over a system install. If a bundled binary cannot run, the app falls back to the next ffmpeg it finds.

**Licence note:** these are GPL builds (they include libx264). If you distribute the app with them, the GPL obligations for ffmpeg apply. BtbN also publishes `-lgpl` builds, which leave out x264; the hardware encoders still work with those.

### App name: release vs dev

Release bundles (`pnpm bundle`, `pnpm build:mac`, `pnpm build:window`, CI) are named **MyEasyRecorder** (`com.myeasyrecorder.desktop`); `src-tauri/tauri.bundle.conf.json` sets that. Everything else (`pnpm tauri dev`, `pnpm tauri build --debug`) uses `src-tauri/tauri.conf.json` and is named **MyEasyRecorderDev** (`com.myeasyrecorder.desktop.dev`). The two install side by side and keep separate permissions, settings and data folders.

### macOS permissions during development

macOS ties Screen Recording, Camera and Microphone permissions to the app's code signature. Two things follow from that:

1. **Launch the bundled app** (Finder, Dock or `open`), not the bare binary from a terminal. When you launch the binary from a terminal, macOS checks the terminal's permissions instead of the app's. Without camera permission, the process is killed the moment it touches the camera.
2. Debug builds are signed ad-hoc, and each rebuild gets a new signature, which normally resets the permission. To avoid that, run this after each build:

```sh
pnpm tauri build --debug --bundles app
./scripts/sign-dev.sh          # signs bundled helpers, then the app with: designated => identifier "com.myeasyrecorder.desktop.dev"
open "src-tauri/target/debug/bundle/macos/MyEasyRecorderDev.app"
```

Grant Screen Recording to that bundle once. The grant then survives later rebuilds.

## Features

| Area | What works |
|---|---|
| Screen capture | Full display, any monitor, single window (follows the window), custom region. Cursor on/off. Can hide the recorder's own windows from the capture. Backends: ScreenCaptureKit (macOS), Windows.Graphics.Capture (Windows), PipeWire portal or X11 via xcap (Linux). |
| Camera | Device selection, 720p/1080p, live preview, show/hide during recording. Survives disconnects: it reconnects automatically, and the layout falls back to screen-only in the meantime. Background **blur** or **removal** (the person is cut out over the screen) through Apple Vision person segmentation. It runs on its own thread, so recording never waits for it. |
| Audio | Microphone selection with a live level meter and gain/mute. System audio: ScreenCaptureKit on macOS (the recorder's own audio is excluded), WASAPI loopback on Windows, the PulseAudio/PipeWire monitor source on Linux. Mic and system audio are mixed into a 48 kHz AAC track. **Lip sync** slider (−300 to +300 ms) delays the audio to match a webcam that delivers frames late. |
| Layouts | Bubble (picture-in-picture circle), Card (rounded rectangle), side by side, camera left, screen only, camera only. Also: size, border width and colour, corner radius, mirroring, margins, spacing, background colour, and a 9-point alignment grid. You can drag and resize the camera directly on the preview, and drag the divider in split layouts. |
| Live layout changes | Layout changes made during recording are animated (350 ms ease) and rendered into the recording itself, not just the preview. Each change is also saved with a timestamp in the checkpoint's `layoutEvents`. |
| Mobile optimized mode | 9:16, 4:5, 1:1 or a custom canvas. The camera can sit at the top, at the bottom, float, or be hidden. Smart follow: a dead zone, critically damped spring smoothing, zoom from 1× to 3×, sensitivity and smoothing sliders, and optional dynamic zoom (zooms in on clicks, pulls back on fast moves). The viewport always stays inside the screen bounds. A minimap shows the viewport; drag it to aim manually. |
| Checkpoints | Each pause finalizes a separate MP4 checkpoint. The timeline shows a thumbnail, duration and status for each one. You can play, delete or drag to reorder checkpoints while paused, and resume as many times as you like. |
| Editor | Plays all kept checkpoints in order, respecting trims. Trim handles and "set start/end at playhead". Reorder, delete, rename. **Change layout** re-renders a checkpoint from its source tracks with any layout, camera position or background effect, with a live preview frame. **Restore recorded layout** brings the original back. |
| Export | H.264 + AAC MP4. Presets: 1080×1920, 1920×1080, 1080×1080, the original canvas, or custom. 24/30/60 fps. Standard, High and Maximum quality. Encoder: Auto, hardware (VideoToolbox / NVENC / QSV / AMF) or x264. When the aspect ratio changes, you can fit with black bars, crop, or fill the background with blur. Progress, time remaining and cancel are shown. |
| Reliability | Crash-safe raw files (fragmented MP4). The manifest is written atomically. On the next launch, checkpoints left unfinished by a crash are recovered automatically. If the encoder or capture fails mid-segment, the app pauses and keeps everything recorded so far. A failed checkpoint never affects the others. |

## Architecture

```
src-tauri/src
├── capture/      macos.rs (ScreenCaptureKit + system audio), windows.rs (WGC, loopback,
│                 WDA_EXCLUDEFROMCAPTURE), linux.rs (xcap: PipeWire portal / X11, monitor source)
├── camera.rs     nokhwa webcam capture → BGRA frame slot, auto-reconnect
├── camera_fx.rs  Vision person segmentation → background blur / cut-out
├── audio.rs      cpal microphone, peak metering, gain, WAV sinks (Windows loopback)
├── compositor/   layout model + pure geometry (layout.rs), SIMD renderer (render.rs),
│                 SceneAnimator transitions (mod.rs)
├── tracking.rs   SmartViewport: dead zone, spring smoothing, clamping, dynamic zoom
├── recorder.rs   Engine: state machine, compositor loop, preview, supervisor, finalize
├── tracks.rs     per-checkpoint source tracks (screen + camera + per-frame crop metadata)
├── relayout.rs   re-render a checkpoint from its tracks with a new layout; preview; revert
├── segments.rs   Segment/SessionManifest: delete, reorder, trim, retained order
├── encoder.rs    ffmpeg discovery, HW encoder probe, live segment encoder, mux
├── export.rs     concat/trim/scale filtergraph, progress, cancellation
├── storage.rs    on-disk layout, atomic manifest updates
├── platform.rs   cursor position (CGEvent, no Accessibility needed), permissions
├── commands.rs   Tauri commands (all blocking work off the UI thread)
└── selftest.rs   opt-in real-device end-to-end run
```

### How a recording flows

```
ScreenCaptureKit ─┐ (BGRA, latest-frame slot)
nokhwa camera ────┤
                  ▼
        compositor thread @ fps ── scene (layout + transition) + smart viewport
                  │  renders 1 canvas / tick, CFR by wall clock (dup if late)
                  ├──► encoder thread ──► ffmpeg (VideoToolbox) ──► raw/seg-N.video.mp4 (fragmented)
                  ├──► tracks thread ──► tracks/seg-N.screen.mp4 + .camera.mp4 + .json (same frame count)
                  └──► preview thread ──► JPEG ──► Tauri Channel ──► <canvas>
camera-fx thread: camera slot → Vision mask → blurred / cut-out frame slot (compositor picks newest)
cpal mic / SCK system audio ──► WAV sinks (armed at segment start)

pause → stop encoder + sinks → finalize thread: mux (mix, apply lip-sync delay, pad and cut to
the video's exact duration) → seg-N.mp4 + thumbnail → manifest (Ready)
change layout → decode tracks → same renderer → encode → copy audio → seg-N.mp4 (original kept)
export → ffmpeg trim + concat of retained checkpoints → scale/fit → H.264/AAC MP4
```

The live preview runs through the same Rust renderer as the recording, so what you see is exactly what gets recorded. The video is constant frame rate and timed by the wall clock: frame *n* belongs to `t0 + n/fps`. If the compositor falls behind, it repeats the last frame instead of drifting. Audio starts at `t0` and is cut or padded to `frames/fps`, which keeps A/V in sync within each checkpoint and across the concatenated export.

### State machine

`Idle → Preparing → Recording ⇄ (Pausing → Paused → Resuming) → Stopping → Processing → Completed`, with `Error` reachable from any state. Export jobs report `Exporting`, then completed, cancelled or error. Source, canvas and frame-rate changes are rejected while a session is open, so every checkpoint in a session has the same format. Layout, camera device, mic gain and tracking settings can change at any time.

### Storage

```
~/Movies/MyEasyRecorder/          (dev builds: ~/Movies/MyEasyRecorderDev/)
  sessions/<id>/manifest.json, seg-001.mp4, seg-001.jpg, raw/…
  sessions/<id>/tracks/seg-001.{screen.mp4,camera.mp4,json}   source tracks (editable layout)
  sessions/<id>/seg-001.original.mp4                          kept after the first re-layout
  exports/*.mp4
  logs/mero-recorder.log
```

Set `MERO_DATA_DIR` to store this somewhere else.

## Testing

```sh
cd src-tauri && cargo test          # 29 unit + end-to-end pipeline tests
cargo test --release render_bench -- --ignored --nocapture   # compositor timing
./scripts/check-linux.sh            # build + test for Linux in Docker
```

`pipeline_tests.rs` uses synthetic frames to exercise the real pipeline:
- the compositor, live encoder, source tracks, WAV sink, mux, delete/reorder/trim and export;
- a re-layout from tracks, checked by pixel colour (screen in the centre before, camera after), followed by a revert;
- the lip-sync delay: a click at 0.2 s moves to 0.35 s with +150 ms and to 0.1 s with −100 ms.

Durations and A/V sync are checked with ffprobe. The Vision segmentation test runs on macOS. `.github/workflows/ci.yml` builds, tests and bundles the app on macOS, Windows and Linux.

**Real-device self-test:** create `~/Movies/MyEasyRecorder/selftest.flag` (`MyEasyRecorderDev/` for dev builds) (or set `MERO_SELFTEST=1`) and launch the app. The self-test:
1. Records three checkpoints with screen, camera and mic, with an 80 ms lip-sync delay and source tracks on. During the session it changes the layout live, drags the camera bubble, and switches the camera background to blur and then cut-out.
2. Re-lays-out checkpoint 1 from its tracks, then restores the original.
3. Deletes the middle checkpoint and exports at 1080×1920.
4. Records a social-mode clip.
5. Records system audio only while `afplay` plays a sound.

Results are written to the log with the `SELFTEST` prefix, and sample frames go to `exports/selftest-*.jpg`. Verified on an Apple Silicon MacBook Pro (macOS 27) with the bundled-sidecar build:
- 3024×1964 capture with 0 duplicated frames, with three live encoders and Vision segmentation running;
- checkpoint durations exact to the frame, and audio and video streams of identical length;
- the re-layout took 4.2 s for a 4 s checkpoint and kept its exact duration;
- export length equal to the sum of the kept checkpoints;
- system audio peaked at −5.4 dB.

## Platform support and limitations

- **macOS 13+:** fully implemented and tested on real hardware. System audio needs Screen Recording permission. Background effects need macOS 12+ (Vision).
- **Windows 10 2004+ / 11:** Windows.Graphics.Capture backend for displays, windows and regions (cropped on the GPU). Also WASAPI loopback for system audio, and `WDA_EXCLUDEFROMCAPTURE` to hide the app.
  - The capture, audio, platform and encoder modules type-check against the real `windows-capture`/`windows` crates (cross-checked from macOS).
  - A full Windows build needs the MSVC toolchain, so it runs in CI. Nothing has run on a Windows machine yet.
  - Older Windows versions draw a yellow capture border.
- **Linux:** xcap backend: the PipeWire ScreenCast portal on Wayland (the system asks which screen to share), XCB on X11.
  - Window capture works on X11 only; Wayland does not allow capturing arbitrary windows.
  - The app cannot hide its own windows on Linux.
  - On X11 the cursor is not drawn into the capture.
  - System audio uses the first "Monitor of …" input.
  - Not compiled or run here. `scripts/check-linux.sh` (Docker) and CI cover the build.
- **Background effects** are macOS-only. Windows and Linux show the control disabled.
- **Lip sync** is a manual offset, because the app has no way to measure a webcam's latency. Typical values are +50 to +120 ms.
- **Editable layout** adds roughly 1–2× the checkpoint's size on disk for the source tracks. Turn it off under Output → "Editable layout after recording". Checkpoints recorded without tracks, or recovered after a crash, keep their composite only.

Keyboard shortcuts: **⌘⇧R** to start or finish, **⌘⇧P** to pause or resume.
