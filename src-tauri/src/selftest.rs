//! Opt-in end-to-end check with real devices: launch with `MERO_SELFTEST=1`.
//! Records a screen + camera + mic session with several checkpoints, live layout changes and
//! camera background effects, re-lays-out a checkpoint from its source tracks (and restores
//! it), deletes a checkpoint, exports a portrait MP4, records a social-mode session, and
//! records system audio while another app plays sounds.
//! Progress is logged with the `SELFTEST` prefix; results land in the exports folder.

use crate::capture;
use crate::compositor::layout::{LayoutKind, Side};
use crate::compositor::{CameraBackground, Layout};
use crate::encoder;
use crate::export::{build_args, inputs_for, run_export, EncoderChoice, ExportOptions, FitMode, JobHandle, Quality};
use crate::recorder::{Engine, RecorderState, StudioConfig};
use crate::segments::{RecordingMode, SegmentStatus};
use crate::storage;
use crate::tracking::TrackingSettings;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

macro_rules! step {
    ($($t:tt)*) => { log::info!("SELFTEST {}", format!($($t)*)) };
}

fn wait_state(engine: &Engine, want: RecorderState, secs: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if engine.state() == want {
            return true;
        }
        sleep(100);
    }
    false
}

pub fn run(engine: Arc<Engine>) {
    if let Err(e) = run_inner(&engine) {
        step!("FAIL: {e}");
    }
}

fn run_inner(engine: &Arc<Engine>) -> Result<(), String> {
    let t = Instant::now();
    while engine.ffmpeg().is_none() && t.elapsed() < Duration::from_secs(20) {
        sleep(200);
    }
    let info = engine.ffmpeg().ok_or("ffmpeg missing")?;
    // Let the UI finish its own startup configuration first.
    sleep(4000);
    let displays = capture::list_displays().map_err(|e| e.to_string())?;
    let cameras = crate::camera::list().unwrap_or_default();
    let mics = crate::audio::list_inputs();
    step!("displays={} cameras={:?} mics={:?}", displays.len(), cameras.iter().map(|c| &c.name).collect::<Vec<_>>(), mics.iter().map(|m| &m.name).collect::<Vec<_>>());
    let display = displays.first().ok_or("no display")?;

    let mut cfg = StudioConfig {
        mode: RecordingMode::Screen,
        screen: Some(capture::CaptureTarget::Display { display_id: display.id }),
        camera_id: cameras.first().map(|c| c.id.clone()),
        mic_enabled: !mics.is_empty(),
        audio_delay_ms: 80,
        editable_tracks: true,
        width: 1920,
        height: 1080,
        fps: 30,
        ..Default::default()
    };
    let st = engine.configure(cfg.clone()).map_err(|e| e.to_string())?;
    step!("configured: {}", serde_json::to_string(&st).unwrap_or_default());
    engine.set_layout(Layout { kind: LayoutKind::Pip, ..Default::default() }, false);
    let t = Instant::now();
    while !engine.sources_status().camera.active && t.elapsed() < Duration::from_secs(8) {
        sleep(200);
    }
    sleep(1000);
    step!("sources after warmup: {}", serde_json::to_string(&engine.sources_status()).unwrap_or_default());

    // Session 1: three checkpoints with live layout changes.
    engine.start().map_err(|e| e.to_string())?;
    sleep(2500);
    engine.set_layout(Layout { kind: LayoutKind::Split, split_side: Side::Right, ..Default::default() }, true);
    sleep(1500);
    engine.pause().map_err(|e| e.to_string())?;
    sleep(800);
    engine.resume().map_err(|e| e.to_string())?;
    let mut l = Layout { kind: LayoutKind::Pip, ..Default::default() };
    for i in 0..30 {
        // Simulated drag of the camera bubble across the canvas.
        l.camera.x = 1.0 - i as f32 / 30.0;
        engine.set_layout(l.clone(), false);
        sleep(50);
    }
    sleep(500);
    engine.pause().map_err(|e| e.to_string())?;
    engine.resume().map_err(|e| e.to_string())?;
    // Checkpoint 3: background blur, then person cut-out, on the real camera.
    let mut fx = Layout { kind: LayoutKind::Pip, ..Default::default() };
    fx.camera.size = 0.42;
    fx.camera.background = CameraBackground::Blur;
    engine.set_layout(fx.clone(), true);
    sleep(1600);
    fx.camera.background = CameraBackground::Remove;
    engine.set_layout(fx, false);
    sleep(1600);
    let status = engine.stop().map_err(|e| e.to_string())?;
    let sid = status.session_id.ok_or("no session id")?;
    let m = storage::read_session(&sid).map_err(|e| e.to_string())?;
    for s in &m.segments {
        step!("segment #{} status={:?} duration={:.3}s frames={} events={} err={:?}", s.number, s.status, s.duration, s.frames, s.layout_events.len(), s.error);
    }
    if m.segments.len() != 3 || m.segments.iter().any(|s| s.status != SegmentStatus::Ready) {
        return Err("expected 3 ready checkpoints".into());
    }
    if m.segments.iter().any(|s| s.tracks.is_none() || s.audio_delay_ms != 80) {
        return Err("expected source tracks and an 80 ms audio delay on every checkpoint".into());
    }
    let dir = storage::session_dir(&sid);
    let exports = storage::exports_dir();
    let third = &m.segments[2];
    grab(&info, &dir.join(&third.file), 0.9, &exports.join("selftest-blur.jpg"));
    grab(&info, &dir.join(&third.file), 2.6, &exports.join("selftest-cutout.jpg"));

    // Re-layout checkpoint 1 from its source tracks, check it, then restore the original.
    let first = m.segments[0].clone();
    let mut new_layout = Layout { kind: LayoutKind::Split, split_side: Side::Left, split_ratio: 0.4, ..Default::default() };
    new_layout.camera.background = CameraBackground::Blur;
    let t = Instant::now();
    let m1 = crate::relayout::render_segment(&info, &sid, &first.id, &new_layout, &|_| {}).map_err(|e| e.to_string())?;
    let re = m1.segment(&first.id).map_err(|e| e.to_string())?;
    let d = encoder::probe_duration(&info, &dir.join(&re.file)).map_err(|e| e.to_string())?;
    step!("relayout #{} in {:.1}s: duration {:.3}s (was {:.3}s) original={:?}", re.number, t.elapsed().as_secs_f64(), d, first.duration, re.original_file);
    grab(&info, &dir.join(&re.file), 1.0, &exports.join("selftest-relayout.jpg"));
    if (d - first.duration).abs() > 0.1 || re.original_file.is_none() {
        return Err("relayout produced a wrong file".into());
    }
    crate::relayout::RelayoutManager::default().revert(&info, &sid, &first.id).map_err(|e| e.to_string())?;
    step!("relayout reverted");

    // Delete checkpoint #2 and export portrait.
    let second = m.segments[1].id.clone();
    let (removed, m) = storage::update_manifest(&sid, |mm| mm.remove_segment(&second)).map_err(|e| e.to_string())?;
    let stem = removed.file.trim_end_matches(".mp4").to_string();
    let tracks: Vec<String> = ["screen.mp4", "camera.mp4", "json"].iter().map(|k| format!("tracks/{stem}.{k}")).collect();
    let mut files = vec![removed.file.as_str(), removed.thumbnail.as_deref().unwrap_or("")];
    files.extend(tracks.iter().map(|s| s.as_str()));
    storage::remove_files(&dir, &files);
    let expected: f64 = m.retained().iter().map(|s| s.trimmed_duration()).sum();
    let out = storage::exports_dir().join("selftest-portrait.mp4");
    let opts = ExportOptions { width: 1080, height: 1920, fps: 30, quality: Quality::Standard, encoder: EncoderChoice::Auto, fit: FitMode::Blur, output_path: None };
    let args = build_args(&inputs_for(&m).map_err(|e| e.to_string())?, &opts, info.live_encoder(), &out);
    run_export(&info, &args, expected, &JobHandle::new(), |_, _| {}).map_err(|e| e.to_string())?;
    let got = encoder::probe_duration(&info, &out).map_err(|e| e.to_string())?;
    step!("export {} duration {:.3}s expected {:.3}s", out.display(), got, expected);

    // Session 2: social mode with smart follow.
    cfg.mode = RecordingMode::Social;
    cfg.width = 1080;
    cfg.height = 1920;
    engine.configure(cfg.clone()).map_err(|e| e.to_string())?;
    engine.set_tracking(TrackingSettings { zoom: 1.6, dynamic_zoom: true, ..Default::default() });
    engine.set_layout(Layout { kind: LayoutKind::Split, split_side: Side::Top, gap: 0.0, ..Default::default() }, false);
    sleep(2000);
    engine.start().map_err(|e| e.to_string())?;
    sleep(3000);
    let st = engine.stop().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Completed, 10) {
        return Err("social session did not complete".into());
    }
    let m2 = storage::read_session(st.session_id.as_deref().unwrap_or_default()).map_err(|e| e.to_string())?;
    for s in &m2.segments {
        step!("social segment #{} status={:?} duration={:.3}s file={}", s.number, s.status, s.duration, storage::session_dir(&m2.id).join(&s.file).display());
    }

    // Session 3: system audio only, while another process plays sounds.
    cfg.mode = RecordingMode::Screen;
    cfg.width = 1280;
    cfg.height = 720;
    cfg.camera_id = None;
    cfg.mic_enabled = false;
    cfg.system_audio = true;
    cfg.editable_tracks = false;
    engine.configure(cfg).map_err(|e| e.to_string())?;
    sleep(1500);
    step!("system audio source: {}", serde_json::to_string(&engine.sources_status().system_audio).unwrap_or_default());
    engine.start().map_err(|e| e.to_string())?;
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(3200) {
        let _ = std::process::Command::new("/usr/bin/afplay").args(["-v", "1", "/System/Library/Sounds/Glass.aiff"]).status();
    }
    let st = engine.stop().map_err(|e| e.to_string())?;
    let m3 = storage::read_session(st.session_id.as_deref().unwrap_or_default()).map_err(|e| e.to_string())?;
    let seg = m3.segments.first().ok_or("no system audio segment")?;
    let max_db = max_volume(&info, &storage::session_dir(&m3.id).join(&seg.file));
    step!("system audio segment {:.2}s max_volume={:?} dB", seg.duration, max_db);
    if max_db.map(|v| v < -45.0).unwrap_or(true) {
        return Err("system audio was silent".into());
    }

    step!("PASS sessions={} {} {}", sid, m2.id, m3.id);
    Ok(())
}

fn grab(info: &encoder::FfmpegInfo, video: &std::path::Path, at: f64, out: &std::path::Path) {
    let args: Vec<String> = ["-v", "error", "-y", "-ss", &format!("{at:.2}"), "-i", &video.to_string_lossy(), "-frames:v", "1", &out.to_string_lossy()]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Err(e) = encoder::run(&info.ffmpeg, &args) {
        step!("frame grab failed: {e}");
    }
}

fn max_volume(info: &encoder::FfmpegInfo, video: &std::path::Path) -> Option<f64> {
    let out = encoder::command(&info.ffmpeg).arg("-i").arg(video).args(["-af", "volumedetect", "-vn", "-f", "null", "-"]).output().ok()?;
    let err = String::from_utf8_lossy(&out.stderr);
    err.lines().find_map(|l| l.split("max_volume:").nth(1)).and_then(|v| v.trim().trim_end_matches("dB").trim().parse().ok())
}

/// Mini recorder check on a real window: shrink, verify geometry and that the bar is not
/// captured, then restore. Triggered by `<data>/minitest.flag`; results are `MINITEST` log lines.
pub fn mini_check(app: tauri::AppHandle) {
    use tauri::Manager;
    let log = |m: String| log::info!("MINITEST {m}");
    let Some(win) = app.get_webview_window("main") else { return log("FAIL no main window".into()) };
    let state = app.state::<crate::mini::MiniState>();
    std::thread::sleep(std::time::Duration::from_secs(2));

    let sleep = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    let before = (win.outer_position().ok(), win.inner_size().ok());
    if let Err(e) = crate::mini::enter(&win, &state) {
        return log(format!("FAIL enter: {e}"));
    }
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let scale = win.scale_factor().unwrap_or(1.0);
    let size = win.inner_size().unwrap_or_default().to_logical::<f64>(scale);
    let pos = win.outer_position().unwrap_or_default();
    log(format!(
        "mini size {:.0}x{:.0} (want {}x{}) at {:?}, on top {}",
        size.width, size.height, crate::mini::MINI_WIDTH, crate::mini::MINI_HEIGHT, pos, win.is_always_on_top().unwrap_or(false)
    ));
    let size_ok = (size.width - crate::mini::MINI_WIDTH).abs() < 2.0 && (size.height - crate::mini::MINI_HEIGHT).abs() < 2.0;
    let bar_pos = win.outer_position().unwrap_or_default();
    let target = crate::mini::mini_position(&win);
    let area_bottom = win.current_monitor().ok().flatten().map(|m| m.work_area().position.y + m.work_area().size.height as i32);
    let placed_ok = target.is_some_and(|t| (bar_pos.x - t.x).abs() <= 2 && (bar_pos.y - t.y).abs() <= 2)
        && area_bottom.is_some_and(|b| bar_pos.y + (crate::mini::MINI_HEIGHT * scale) as i32 <= b && bar_pos.y > b - (120.0 * scale) as i32);
    log(format!("bar placed at bottom centre: {placed_ok} ({bar_pos:?} vs {target:?}, work area bottom {area_bottom:?})"));
    let above = crate::mini::set_expanded(&win, &state, true).unwrap_or(false);
    let open = win.inner_size().unwrap_or_default().to_logical::<f64>(scale);
    let open_pos = win.outer_position().unwrap_or_default();
    let _ = crate::mini::set_expanded(&win, &state, false);
    let closed = win.inner_size().unwrap_or_default().to_logical::<f64>(scale);
    let closed_pos = win.outer_position().unwrap_or_default();
    // Panel opens above the bar at the bottom of the screen: the bar's bottom edge stays put.
    let grow = ((crate::mini::MINI_EXPANDED_HEIGHT - crate::mini::MINI_HEIGHT) * scale).round() as i32;
    let expand_ok = (open.height - crate::mini::MINI_EXPANDED_HEIGHT).abs() < 2.0
        && above
        && (open_pos.y - (bar_pos.y - grow)).abs() <= 2
        && (closed.height - crate::mini::MINI_HEIGHT).abs() < 2.0
        && (closed_pos.y - bar_pos.y).abs() <= 2;
    log(format!("checkpoint panel: above={above} open {:.0}x{:.0} at {open_pos:?}, closed {:.0}x{:.0} at {closed_pos:?}, ok={expand_ok}", open.width, open.height, closed.width, closed.height));
    let size_ok = size_ok && placed_ok && expand_ok;

    // Is the bar's red Record button visible to screen capture? Count red pixels in its area,
    // with exclusion on (as recorded) and off (control: proves the bar is detectable).
    let red_in_bar = |exclude: bool| -> Option<(usize, usize)> {
        let monitor = win.current_monitor().ok()??;
        // The display the bar is on: match the monitor's origin (in points) to the display's.
        let sf = monitor.scale_factor();
        let (ox, oy) = (monitor.position().x as f64 / sf, monitor.position().y as f64 / sf);
        let display = capture::list_displays()
            .ok()?
            .into_iter()
            .min_by(|a, b| ((a.x as f64 - ox).abs() + (a.y as f64 - oy).abs()).total_cmp(&((b.x as f64 - ox).abs() + (b.y as f64 - oy).abs())))?;
        let frame = crate::recorder::snapshot_frame(display.id, exclude).ok()?;
        let (mx, my) = (monitor.position().x as f64, monitor.position().y as f64);
        let fx = frame.width as f64 / monitor.size().width as f64;
        let fy = frame.height as f64 / monitor.size().height as f64;
        let wsize = win.outer_size().ok()?;
        let x0 = ((pos.x as f64 - mx) * fx).max(0.0) as u32;
        let y0 = ((pos.y as f64 - my) * fy).max(0.0) as u32;
        let x1 = (((pos.x as f64 - mx) + wsize.width as f64) * fx).min(frame.width as f64) as u32;
        let y1 = (((pos.y as f64 - my) + wsize.height as f64) * fy).min(frame.height as f64) as u32;
        let (mut red, mut total) = (0, 0);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * frame.width + x) * 4) as usize;
                let (b, g, r) = (frame.data[i], frame.data[i + 1], frame.data[i + 2]);
                total += 1;
                if r > 200 && g < 110 && b < 100 {
                    red += 1;
                }
            }
        }
        Some((red, total))
    };
    let shown = red_in_bar(false);
    let hidden = red_in_bar(true);
    // Whatever is behind the bar (the Dock, other windows) may be red too: measure it with the
    // bar hidden and compare against that, not against zero.
    let _ = win.hide();
    sleep(500);
    let behind = red_in_bar(false);
    let _ = win.show();
    sleep(500);
    log(format!("monitor {:?} at {:?}", win.current_monitor().ok().flatten().and_then(|m| m.name().cloned()), win.current_monitor().ok().flatten().map(|m| *m.position())));
    log(format!("red px in bar area: exclusion off {shown:?}, exclusion on {hidden:?}, bar hidden {behind:?} (red, total)"));
    let base = behind.map(|(r, _)| r).unwrap_or(0);
    let detectable = shown.is_some_and(|(red, total)| red.saturating_sub(base) * 100 > total * 3);
    let excluded = detectable && hidden.is_some_and(|(red, total)| red.abs_diff(base) * 100 < total);

    if let Err(e) = crate::mini::exit(&win, &state) {
        return log(format!("FAIL exit: {e}"));
    }
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let after = (win.outer_position().ok(), win.inner_size().ok());
    // macOS clamps a window taller than the visible area when it is restored; allow for that.
    let visible_h = win.current_monitor().ok().flatten().map(|m| m.work_area().size.height).unwrap_or(u32::MAX);
    let restored = match (before, after) {
        ((Some(bp), Some(bs)), (Some(ap), Some(as_))) => bp == ap && bs.width == as_.width && as_.height == bs.height.min(visible_h),
        _ => false,
    };
    log(format!("restored {restored}: before {before:?} after {after:?}, on top {}", win.is_always_on_top().unwrap_or(true)));
    // Entering mini mode from a zoomed or full-screen window: macOS animates out of those, and
    // the bar must still end up at its size, then return to the same state.
    let mut states_ok = true;
    for start in ["maximized", "fullscreen"] {
        if start == "maximized" {
            let _ = win.maximize();
        } else {
            let _ = win.set_fullscreen(true);
        }
        sleep(1500);
        let t = std::time::Instant::now();
        if let Err(e) = crate::mini::enter(&win, &state) {
            return log(format!("FAIL enter from {start}: {e}"));
        }
        let entered_in = t.elapsed().as_millis();
        sleep(800);
        let scale = win.scale_factor().unwrap_or(1.0);
        let size = win.inner_size().unwrap_or_default().to_logical::<f64>(scale);
        let ok = (size.width - crate::mini::MINI_WIDTH).abs() < 2.0 && (size.height - crate::mini::MINI_HEIGHT).abs() < 2.0;
        let _ = crate::mini::exit(&win, &state);
        sleep(1500);
        let back = if start == "maximized" { win.is_maximized().unwrap_or(false) } else { win.is_fullscreen().unwrap_or(false) };
        log(format!("from {start}: mini size {:.0}x{:.0} ok={ok} (entered in {entered_in} ms), back to {start}={back}", size.width, size.height));
        states_ok &= ok && back;
        // Leave the window in its normal state for the next check.
        let _ = if start == "maximized" { win.unmaximize() } else { win.set_fullscreen(false) };
        for _ in 0..40 {
            if !win.is_fullscreen().unwrap_or(false) && !win.is_maximized().unwrap_or(false) {
                break;
            }
            sleep(100);
        }
        sleep(2000);
    }
    log(format!(
        "{} size_ok={size_ok} detectable={detectable} excluded={excluded} restored={restored} states_ok={states_ok}",
        if size_ok && excluded && restored && states_ok { "PASS" } else { "FAIL" }
    ));
}

/// Video frame size of a file, via ffprobe.
fn video_size(info: &encoder::FfmpegInfo, path: &std::path::Path) -> Option<(u32, u32)> {
    let probe = info.ffprobe.as_ref()?;
    let out = encoder::command(probe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0:s=x"])
        .arg(path)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let (w, h) = s.trim().split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Switch modes between checkpoints with the real recorder: Screen → (pause) Mobile → (pause)
/// Screen, check each checkpoint's canvas, re-layout preview and a single export.
/// Triggered by `<data>/modetest.flag`; results are `MODETEST` log lines.
pub fn mode_switch_check(engine: Arc<Engine>) {
    let log = |m: String| log::info!("MODETEST {m}");
    match mode_switch_inner(&engine, &log) {
        Ok(()) => log("PASS".into()),
        Err(e) => log(format!("FAIL {e}")),
    }
}

fn mode_switch_inner(engine: &Arc<Engine>, log: &dyn Fn(String)) -> Result<(), String> {
    let t = Instant::now();
    while engine.ffmpeg().is_none() && t.elapsed() < Duration::from_secs(20) {
        sleep(200);
    }
    let info = engine.ffmpeg().ok_or("ffmpeg missing")?;
    sleep(4000);
    let display = capture::list_displays().map_err(|e| e.to_string())?.into_iter().next().ok_or("no display")?;
    let screen_cfg = StudioConfig {
        mode: RecordingMode::Screen,
        screen: Some(capture::CaptureTarget::Display { display_id: display.id }),
        camera_id: None,
        mic_enabled: false,
        system_audio: false,
        editable_tracks: true,
        width: 1280,
        height: 720,
        fps: 30,
        ..Default::default()
    };
    let social_cfg = StudioConfig { mode: RecordingMode::Social, width: 720, height: 1280, ..screen_cfg.clone() };
    engine.configure(screen_cfg.clone()).map_err(|e| e.to_string())?;
    engine.set_layout(Layout { kind: LayoutKind::ScreenOnly, ..Default::default() }, false);
    sleep(1500);

    engine.start().map_err(|e| e.to_string())?;
    sleep(1500);
    let refused = engine.configure(social_cfg.clone()).is_err();
    log(format!("mode change refused while recording: {refused}"));
    engine.pause().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Paused, 10) {
        return Err("did not pause".into());
    }
    engine.configure(social_cfg).map_err(|e| format!("switch to mobile while paused: {e}"))?;
    engine.set_layout(Layout { kind: LayoutKind::Split, split_side: Side::Top, ..Default::default() }, false);
    sleep(800);
    engine.resume().map_err(|e| format!("resume in mobile: {e}"))?;
    sleep(2000);
    engine.pause().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Paused, 10) {
        return Err("did not pause (2)".into());
    }
    engine.configure(screen_cfg).map_err(|e| format!("switch back to screen: {e}"))?;
    engine.set_layout(Layout { kind: LayoutKind::ScreenOnly, ..Default::default() }, false);
    sleep(800);
    engine.resume().map_err(|e| e.to_string())?;
    sleep(1500);
    let st = engine.stop().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Completed, 15) {
        return Err("session did not complete".into());
    }
    let sid = st.session_id.ok_or("no session id")?;
    let m = storage::read_session(&sid).map_err(|e| e.to_string())?;
    let dir = storage::session_dir(&sid);
    let want = [(1280, 720), (720, 1280), (1280, 720)];
    let mut ok = refused && m.segments.len() == 3;
    for (s, want) in m.segments.iter().zip(want) {
        let c = m.canvas_of(s);
        let file = video_size(&info, &dir.join(&s.file));
        let good = s.status == SegmentStatus::Ready && (c.width, c.height) == want && file == Some(want);
        ok &= good;
        log(format!("checkpoint #{} {:?} canvas {}x{} mode {:?} file {:?} {:.2}s ok={good}", s.number, s.status, c.width, c.height, s.mode.unwrap_or(m.mode), file, s.duration));
    }
    // Re-layout preview of the portrait checkpoint renders at its own (portrait) canvas.
    let portrait = m.segments.get(1).ok_or("no second checkpoint")?;
    let preview = crate::relayout::RelayoutManager::default().preview(&info, &sid, &portrait.id, &Layout { kind: LayoutKind::Split, split_side: Side::Bottom, ..Default::default() }, 0.5);
    let preview_size = preview.as_ref().ok().and_then(|url| {
        let bytes = decode_base64(url.split(',').nth(1)?);
        image::load_from_memory(&bytes).ok().map(|i| (i.width(), i.height()))
    });
    let preview_ok = preview_size.is_some_and(|(w, h)| h > w);
    ok &= preview_ok;
    log(format!("relayout preview of portrait checkpoint: {preview_size:?} ok={preview_ok} {:?}", preview.err()));
    // One export containing both orientations.
    let expected: f64 = m.retained().iter().map(|s| s.trimmed_duration()).sum();
    let out = storage::exports_dir().join("modetest-mixed.mp4");
    let opts = ExportOptions { width: 1280, height: 720, fps: 30, quality: Quality::Standard, encoder: EncoderChoice::Auto, fit: FitMode::Blur, output_path: None };
    let args = build_args(&inputs_for(&m).map_err(|e| e.to_string())?, &opts, info.live_encoder(), &out);
    run_export(&info, &args, expected, &JobHandle::new(), |_, _| {}).map_err(|e| e.to_string())?;
    let got = encoder::probe_duration(&info, &out).map_err(|e| e.to_string())?;
    let export_ok = (got - expected).abs() < 0.2 && video_size(&info, &out) == Some((1280, 720));
    ok &= export_ok;
    log(format!("export {} {:.2}s (expected {:.2}s) size {:?} ok={export_ok}", out.display(), got, expected, video_size(&info, &out)));
    let _ = storage::delete_session(&sid);
    let _ = std::fs::remove_file(&out);
    if ok {
        Ok(())
    } else {
        Err("see lines above".into())
    }
}

fn decode_base64(s: &str) -> Vec<u8> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes() {
        let Some(v) = A.iter().position(|&a| a == c) else { continue };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// Laser pointer with the real overlay window and recorder, driven by simulated mouse input
/// (`laser_overlay::FAKE_INPUT`): long-press, move, release. Checks the laser shows on screen,
/// stays out of the capture when the app is hidden, and is drawn into the recording.
/// Triggered by `<data>/lasertest.flag`; results are `LASERTEST` log lines.
pub fn laser_check(engine: Arc<Engine>) {
    let log = |m: String| log::info!("LASERTEST {m}");
    let r = laser_inner(&engine, &log);
    *crate::laser_overlay::FAKE_INPUT.lock() = None;
    match r {
        Ok(()) => log("PASS".into()),
        Err(e) => log(format!("FAIL {e}")),
    }
}

fn red_px(f: &crate::frame::Frame, cx: f64, cy: f64, radius: f64) -> usize {
    let (x0, x1) = ((cx - radius).max(0.0) as u32, ((cx + radius) as u32).min(f.width));
    let (y0, y1) = ((cy - radius).max(0.0) as u32, ((cy + radius) as u32).min(f.height));
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * f.width + x) * 4) as usize;
            let (b, g, r) = (f.data[i], f.data[i + 1], f.data[i + 2]);
            if r > 200 && g < 120 && b < 120 {
                n += 1;
            }
        }
    }
    n
}

fn laser_inner(engine: &Arc<Engine>, log: &dyn Fn(String)) -> Result<(), String> {
    let t = Instant::now();
    while engine.ffmpeg().is_none() && t.elapsed() < Duration::from_secs(20) {
        sleep(200);
    }
    sleep(4000);
    let d = capture::list_displays().map_err(|e| e.to_string())?.into_iter().next().ok_or("no display")?;
    let cfg = StudioConfig {
        mode: RecordingMode::Screen,
        screen: Some(capture::CaptureTarget::Display { display_id: d.id }),
        camera_id: None,
        mic_enabled: false,
        system_audio: false,
        editable_tracks: true,
        hide_self: true,
        laser_pointer: true,
        width: 1280,
        height: 720,
        fps: 30,
        ..Default::default()
    };
    engine.configure(cfg).map_err(|e| e.to_string())?;
    engine.set_layout(Layout { kind: LayoutKind::ScreenOnly, ..Default::default() }, false);
    sleep(1500);
    // Point at the middle of the display (global points), mapped to snapshot pixels.
    let (gx, gy) = (d.x + d.points_width * 0.5, d.y + d.points_height * 0.5);
    let to_px = |f: &crate::frame::Frame, x: f64, y: f64| ((x - d.x) / d.points_width * f.width as f64, (y - d.y) / d.points_height * f.height as f64);
    let fake = |p: (f64, f64), down: bool| *crate::laser_overlay::FAKE_INPUT.lock() = Some((p, down));

    engine.start().map_err(|e| e.to_string())?;
    fake((gx, gy), false);
    sleep(600);
    let base = crate::recorder::snapshot_frame(d.id, false).map_err(|e| e.to_string())?;
    let (bx, by) = to_px(&base, gx, gy);
    let radius = base.width.min(base.height) as f64 * 0.04;
    let before = red_px(&base, bx, by, radius);
    let base_hidden = crate::recorder::snapshot_frame(d.id, true).map_err(|e| e.to_string())?;
    let before_hidden = red_px(&base_hidden, bx, by, radius);
    // Long press: hold still past the activation time, then move.
    fake((gx, gy), true);
    sleep(600);
    let overlay_visible = crate::laser_overlay::SHARED.overlay_visible();
    let on_screen = crate::recorder::snapshot_frame(d.id, false).map_err(|e| e.to_string())?;
    let in_capture = crate::recorder::snapshot_frame(d.id, true).map_err(|e| e.to_string())?;
    let shown = red_px(&on_screen, bx, by, radius);
    let captured = red_px(&in_capture, bx, by, radius);
    log(format!("overlay visible {overlay_visible}; red px at cursor: on screen {before} -> {shown}, hidden-app capture {before_hidden} -> {captured}"));
    for i in 0..30 {
        let a = i as f64 / 30.0 * std::f64::consts::TAU;
        fake((gx + a.cos() * d.points_width * 0.1, gy + a.sin() * d.points_height * 0.1), true);
        sleep(33);
    }
    fake((gx, gy), false);
    sleep(600);
    let st = engine.stop().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Completed, 15) {
        return Err("session did not complete".into());
    }
    let sid = st.session_id.ok_or("no session id")?;
    let m = storage::read_session(&sid).map_err(|e| e.to_string())?;
    let seg = m.segments.first().ok_or("no checkpoint")?;
    let meta = crate::tracks::TrackMeta::load(&storage::session_dir(&sid).join(seg.tracks.as_deref().ok_or("no tracks")?)).map_err(|e| e.to_string())?;
    let laser_frames = meta.laser.iter().filter(|f| !f.is_empty()).count();
    log(format!("recording: {} of {} frames carry laser stamps", laser_frames, meta.laser.len()));
    let _ = storage::delete_session(&sid);
    let on_screen_ok = overlay_visible && shown > before + 20;
    let excluded_ok = captured <= before_hidden + 5;
    let video_ok = laser_frames >= 20;
    log(format!("on screen ok={on_screen_ok}, kept out of capture ok={excluded_ok}, in video ok={video_ok}"));
    if on_screen_ok && excluded_ok && video_ok {
        Ok(())
    } else {
        Err("see lines above".into())
    }
}

/// Face transformation with the real camera and recorder: records one checkpoint while
/// switching through every face mode (and effects, placements and the privacy shield), logs
/// the pipeline's tracking state and timing for each, and saves a still of each mode from the
/// recorded video to the exports folder. Triggered by `<data>/facetest.flag`; results are
/// `FACETEST` log lines.
pub fn face_check(engine: Arc<Engine>) {
    let log = |m: String| log::info!("FACETEST {m}");
    match face_inner(&engine, &log) {
        Ok(()) => log("PASS".into()),
        Err(e) => log(format!("FAIL {e}")),
    }
    engine.set_face(crate::face::FaceSettings::default());
}

fn face_inner(engine: &Arc<Engine>, log: &dyn Fn(String)) -> Result<(), String> {
    use crate::face::{AvatarPlacement, FaceEffects, FaceMode, FaceSettings};
    let t = Instant::now();
    while engine.ffmpeg().is_none() && t.elapsed() < Duration::from_secs(20) {
        sleep(200);
    }
    let info = engine.ffmpeg().ok_or("ffmpeg missing")?;
    sleep(4000);
    let camera = crate::camera::list().unwrap_or_default().into_iter().next().ok_or("no camera")?;
    log(format!(
        "camera {:?}; mediapipe models {:?}; hand models {:?}; vision {}",
        camera.name,
        crate::face::detection::models_dir(),
        crate::face::hand_tracking::hand_detection::models_dir(),
        crate::face::detection::vision_supported()
    ));
    let cfg = StudioConfig {
        mode: RecordingMode::Camera,
        screen: None,
        camera_id: Some(camera.id.clone()),
        mic_enabled: false,
        system_audio: false,
        editable_tracks: true,
        width: 1280,
        height: 720,
        fps: 30,
        ..Default::default()
    };
    engine.configure(cfg).map_err(|e| e.to_string())?;
    engine.set_layout(Layout { kind: LayoutKind::CameraOnly, ..Default::default() }, false);
    engine.set_face(FaceSettings::default());
    sleep(2500);

    let base = FaceSettings::default();
    let cases: Vec<(&str, FaceSettings)> = vec![
        ("original", base.clone()),
        ("effects", FaceSettings { effects: FaceEffects { enhance: 0.7, lighting: 0.6, smooth_skin: 0.6, anime_eyes: 0.5, animated_expressions: true, ..Default::default() }, ..base.clone() }),
        ("cartoon", FaceSettings { mode: FaceMode::Cartoon, ..base.clone() }),
        ("avatar3d", FaceSettings { mode: FaceMode::Avatar3d, ..base.clone() }),
        ("anime-face", FaceSettings { mode: FaceMode::Anime, placement: AvatarPlacement::Face, ..base.clone() }),
        ("character-shield", FaceSettings { mode: FaceMode::Character, privacy_shield: true, effects: FaceEffects { outlines: true, animated_expressions: true, ..Default::default() }, ..base.clone() }),
        ("original-again", base.clone()),
    ];
    engine.start().map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let mut marks = Vec::new();
    let mut ok = true;
    for (name, s) in &cases {
        let at = t0.elapsed().as_secs_f64();
        engine.set_face(s.clone());
        // Never calibrate here: whoever sits in front of the camera may not be facing it, and
        // a bad neutral pose would skew the avatar for the rest of the session.
        sleep(3000);
        let st = engine.face().status();
        // The pipeline must keep up in every mode (whether or not a face is in view).
        let keeps_up = !s.active() || st.fps >= 12.0;
        let tracking_ok = !s.needs_tracking() || !matches!(st.tracking, crate::face::pipeline::TrackState::Unavailable | crate::face::pipeline::TrackState::Loading);
        ok &= keeps_up && tracking_ok;
        log(format!(
            "{name}: engine {:?} tracking {:?} showing {:?} {:.1} fps track {:.1} ms render {:.1} ms conf {:.2} yaw {:.0} pitch {:.0} mood {:?} err {:?} hands {:?} {:.1} fps {:.1} ms L {:?} R {:?} err {:?} ok={}",
            st.engine,
            st.tracking,
            st.showing,
            st.fps,
            st.track_ms,
            st.render_ms,
            st.confidence,
            st.yaw,
            st.pitch,
            st.expression.map(|e| e.mood),
            st.error,
            st.hands.state,
            st.hands.fps,
            st.hands.track_ms,
            st.hands.left.as_ref().map(|h| (h.gesture, h.fingers)),
            st.hands.right.as_ref().map(|h| (h.gesture, h.fingers)),
            st.hands.error,
            keeps_up && tracking_ok
        ));
        marks.push((name.to_string(), at + 2.2));
    }
    let st = engine.stop().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Completed, 20) {
        return Err("session did not complete".into());
    }
    let sid = st.session_id.ok_or("no session id")?;
    let m = storage::read_session(&sid).map_err(|e| e.to_string())?;
    let seg = m.segments.first().ok_or("no checkpoint")?;
    let file = storage::session_dir(&sid).join(&seg.file);
    log(format!("checkpoint {:?} {:.2}s size {:?}", seg.status, seg.duration, video_size(&info, &file)));
    ok &= seg.status == SegmentStatus::Ready;
    // Stills of each mode from the recorded video.
    for (name, at) in &marks {
        let out = storage::exports_dir().join(format!("facetest-{name}.png"));
        let r = encoder::command(&info.ffmpeg).args(["-v", "error", "-y", "-ss", &format!("{at:.2}"), "-i"]).arg(&file).args(["-frames:v", "1"]).arg(&out).output();
        log(format!("still {name} at {at:.1}s -> {} {}", out.display(), r.map(|o| o.status.success()).unwrap_or(false)));
    }
    let _ = storage::delete_session(&sid);
    if ok {
        Ok(())
    } else {
        Err("see lines above".into())
    }
}

/// Camera background effects on the real camera: records a few seconds of each mode
/// (original, blur, remove, picture) and saves a still of each to the exports folder.
/// Trigger with `camerabgtest.flag` in the data folder; the picture is the newest imported one
/// (or `camerabgtest.jpg` in the data folder, imported first).
pub fn camera_bg_check(engine: Arc<Engine>) {
    let log = |m: String| log::info!("BGTEST {m}");
    match camera_bg_inner(&engine, &log) {
        Ok(()) => log("PASS".into()),
        Err(e) => log(format!("FAIL {e}")),
    }
}

fn camera_bg_inner(engine: &Arc<Engine>, log: &dyn Fn(String)) -> Result<(), String> {
    let t = Instant::now();
    while engine.ffmpeg().is_none() && t.elapsed() < Duration::from_secs(20) {
        sleep(200);
    }
    let info = engine.ffmpeg().ok_or("ffmpeg missing")?;
    sleep(4000);
    let src = storage::base_dir().join("camerabgtest.jpg");
    if src.exists() {
        crate::backgrounds::import(&src).map_err(|e| e.to_string())?;
    }
    let pic = crate::backgrounds::list().into_iter().next().ok_or("no background picture imported")?;
    let camera = crate::camera::list().unwrap_or_default().into_iter().next().ok_or("no camera")?;
    log(format!("camera {:?} picture {pic} loads {}", camera.name, crate::backgrounds::load(&pic).is_some()));
    let cfg = StudioConfig {
        mode: RecordingMode::Camera,
        screen: None,
        camera_id: Some(camera.id.clone()),
        mic_enabled: false,
        system_audio: false,
        editable_tracks: false,
        width: 1280,
        height: 720,
        fps: 30,
        ..Default::default()
    };
    engine.configure(cfg).map_err(|e| e.to_string())?;
    engine.set_face(crate::face::FaceSettings::default());
    let mut layout = Layout { kind: LayoutKind::CameraOnly, ..Default::default() };
    engine.set_layout(layout.clone(), false);
    sleep(2500);
    let cases: Vec<(&str, CameraBackground, f32)> = vec![
        ("none", CameraBackground::None, 0.0),
        ("blur", CameraBackground::Blur, 0.0),
        ("remove", CameraBackground::Remove, 0.0),
        ("image", CameraBackground::Image, 0.0),
        ("image-blur6", CameraBackground::Image, 0.06),
    ];
    engine.start().map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let mut marks = Vec::new();
    for (name, bg, blur) in &cases {
        let at = t0.elapsed().as_secs_f64();
        layout.camera.background = *bg;
        layout.camera.background_image = Some(pic.clone());
        layout.camera.background_image_blur = *blur;
        engine.set_layout(layout.clone(), false);
        sleep(2500);
        marks.push((name.to_string(), at + 2.0));
    }
    let st = engine.stop().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Completed, 20) {
        return Err("session did not complete".into());
    }
    let sid = st.session_id.ok_or("no session id")?;
    let m = storage::read_session(&sid).map_err(|e| e.to_string())?;
    let seg = m.segments.first().ok_or("no checkpoint")?;
    let file = storage::session_dir(&sid).join(&seg.file);
    for (name, at) in &marks {
        let out = storage::exports_dir().join(format!("bgtest-{name}.png"));
        let r = encoder::command(&info.ffmpeg).args(["-v", "error", "-y", "-ss", &format!("{at:.2}"), "-i"]).arg(&file).args(["-frames:v", "1"]).arg(&out).output();
        log(format!("still {name} at {at:.1}s -> {} {}", out.display(), r.map(|o| o.status.success()).unwrap_or(false)));
    }
    let _ = storage::delete_session(&sid);
    Ok(())
}

/// Recording smoothness on the real devices: 20 s of screen + camera + mic at 1080p30 with
/// source tracks, as most recordings are made. The compositor logs its timing when the
/// recording stops; this logs the frame and duplicate counts. Trigger with `perftest.flag`.
pub fn perf_check(engine: Arc<Engine>) {
    let log = |m: String| log::info!("PERFTEST {m}");
    match perf_inner(&engine, &log) {
        Ok(()) => log("done".into()),
        Err(e) => log(format!("FAIL {e}")),
    }
}

fn perf_inner(engine: &Arc<Engine>, log: &dyn Fn(String)) -> Result<(), String> {
    let t = Instant::now();
    while engine.ffmpeg().is_none() && t.elapsed() < Duration::from_secs(20) {
        sleep(200);
    }
    engine.ffmpeg().ok_or("ffmpeg missing")?;
    sleep(4000);
    let display = capture::list_displays().map_err(|e| e.to_string())?.into_iter().next().ok_or("no display")?;
    let camera = crate::camera::list().unwrap_or_default().into_iter().next();
    let cfg = StudioConfig {
        mode: RecordingMode::Screen,
        screen: Some(capture::CaptureTarget::Display { display_id: display.id }),
        camera_id: camera.as_ref().map(|c| c.id.clone()),
        camera_resolution: 1080,
        mic_enabled: !crate::audio::list_inputs().is_empty(),
        editable_tracks: true,
        width: 1920,
        height: 1080,
        fps: 30,
        ..Default::default()
    };
    engine.configure(cfg).map_err(|e| e.to_string())?;
    engine.set_layout(Layout { kind: LayoutKind::Pip, ..Default::default() }, false);
    sleep(3000);
    let st = engine.sources_status();
    log(format!("screen active {} camera active {} mic active {}", st.screen.active, st.camera.active, st.microphone.active));
    engine.start().map_err(|e| e.to_string())?;
    sleep(20_000);
    let st = engine.stop().map_err(|e| e.to_string())?;
    if !wait_state(engine, RecorderState::Completed, 30) {
        return Err("session did not complete".into());
    }
    let sid = st.session_id.ok_or("no session id")?;
    let m = storage::read_session(&sid).map_err(|e| e.to_string())?;
    if let Some(seg) = m.segments.first() {
        log(format!("checkpoint {:.2}s {:?}", seg.duration, seg.status));
    }
    let _ = storage::delete_session(&sid);
    Ok(())
}
