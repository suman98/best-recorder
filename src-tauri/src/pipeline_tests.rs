//! End-to-end test of the recording pipeline without capture hardware: synthetic screen and
//! camera frames go through the real compositor, live segment encoder, WAV sink, mux,
//! checkpoint operations and final export. Skipped when ffmpeg is not installed.

use crate::audio::WavSink;
use crate::compositor::layout::{LayoutKind, Side};
use crate::compositor::{compute_scene, CameraInput, Layout, Renderer, SceneAnimator, ScreenFit, ScreenInput};
use crate::encoder::{self, SegmentEncoder};
use crate::export::{build_args, inputs_for, run_export, EncoderChoice, ExportOptions, FitMode, JobHandle, Quality};
use crate::frame::Frame;
use crate::segments::{save_manifest, Canvas, RecordingMode, Segment, SegmentStatus, SessionManifest};
use crate::tracking::{SmartViewport, TrackingSettings};
use crate::tracks::{camera_track_size, screen_track_size, TrackSpec, TrackWriter};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn synthetic(w: u32, h: u32, t: u32, seed: u8) -> Frame {
    let mut d = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            d[i] = ((x + t * 4) % 256) as u8;
            d[i + 1] = ((y + t * 2) % 256) as u8;
            d[i + 2] = seed;
            d[i + 3] = 255;
        }
    }
    Frame::new(w, h, d)
}

fn probe_streams(path: &Path) -> Vec<(String, f64)> {
    let out = Command::new(encoder::locate("ffprobe", "MERO_FFPROBE").expect("ffprobe"))
        .args(["-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut p = l.split(',');
            Some((p.next()?.to_string(), p.next()?.parse().ok()?))
        })
        .collect()
}

/// Records one checkpoint of `secs` seconds in real time, switching layout half-way.
fn record_segment(info: &encoder::FfmpegInfo, dir: &Path, number: u32, secs: f64, social: bool) -> Segment {
    record_segment_opts(info, dir, number, secs, social, false)
}

fn record_segment_opts(info: &encoder::FfmpegInfo, dir: &Path, number: u32, secs: f64, social: bool, with_tracks: bool) -> Segment {
    let (cw, ch, fps) = if social { (360u32, 640u32, 30u32) } else { (640u32, 360u32, 30u32) };
    let raw = dir.join("raw").join(format!("seg-{number:03}.video.mp4"));
    let wav = dir.join("raw").join(format!("seg-{number:03}.mic.wav"));
    let sink = WavSink::new();
    sink.start(&wav, 48000, 1).unwrap();
    let enc = SegmentEncoder::start(info, info.live_encoder(), cw, ch, fps, &raw).unwrap();
    let stem = format!("seg-{number:03}");
    let mode = if social { RecordingMode::Social } else { RecordingMode::Screen };
    let tracks = with_tracks.then(|| {
        TrackWriter::start(TrackSpec {
            info,
            encoder: info.live_encoder(),
            dir,
            stem: &stem,
            mode,
            fps,
            screen: Some(screen_track_size(1280, 800, fps, mode)),
            camera: Some(camera_track_size(320, 180)),
        })
        .unwrap()
    });

    let mut renderer = Renderer::new(true);
    let mut anim = SceneAnimator::default();
    let mut tracker = SmartViewport::default();
    let mut layout = Layout { kind: LayoutKind::Pip, ..Default::default() };
    if social {
        layout.kind = LayoutKind::Split;
        layout.split_side = Side::Top;
    }
    let t0 = Instant::now();
    anim.retarget(compute_scene(&layout, cw, ch, true, true), false, t0);
    let total = (secs * fps as f64).round() as u64;
    let mut frames = 0u64;
    let mut sample_clock = 0u64;
    let mut switched = false;
    while frames < total {
        let now = Instant::now();
        let t = now.duration_since(t0).as_secs_f64();
        if !switched && t >= secs / 2.0 {
            switched = true;
            layout.kind = if social { LayoutKind::ScreenOnly } else { LayoutKind::Split };
            anim.retarget(compute_scene(&layout, cw, ch, true, true), true, now);
        }
        let screen = Arc::new(synthetic(1280, 800, frames as u32, ((40 * number) % 256) as u8));
        let cam = Arc::new(synthetic(320, 180, frames as u32, 200));
        let scene = anim.current(now);
        let crop = if social {
            let r = scene.screen.rect;
            let aspect = (r.w * cw as f32 / (r.h * ch as f32)) as f64;
            let c = (200.0 + t * 600.0, 400.0);
            let vp = tracker.update(1.0 / fps as f64, Some(c), false, 1280.0, 800.0, aspect, &TrackingSettings { zoom: 1.4, ..Default::default() });
            (vp.x, vp.y, vp.w, vp.h)
        } else {
            (0.0, 0.0, 1280.0, 800.0)
        };
        let mut buf = vec![0u8; (cw * ch * 4) as usize];
        renderer.render(
            &mut buf,
            cw,
            ch,
            crate::compositor::Background::Color([20, 20, 20, 255]),
            &scene,
            Some(ScreenInput { frame: &screen, crop, fit: if social { ScreenFit::Fill } else { ScreenFit::Contain } }),
            Some(CameraInput { frame: &cam, mirror: true, border_color: [255, 255, 255, 255], alpha: false }),
        );
        let buf = Arc::new(buf);
        let due = ((now.duration_since(t0).as_secs_f64() * fps as f64).floor() as u64 + 1).min(total);
        let before = frames;
        while frames < due {
            assert!(enc.send(buf.clone()));
            frames += 1;
        }
        if let (Some(t), true) = (&tracks, frames > before) {
            assert!(t.push(Some(screen.clone()), crop, Some(cam.clone()), Vec::new(), (frames - before) as u32));
        }
        // audio: 440 Hz tone, in real time alongside the video
        let want = (now.duration_since(t0).as_secs_f64() * 48000.0) as u64;
        let tone: Vec<f32> = (sample_clock..want).map(|n| (n as f32 * 440.0 * std::f32::consts::TAU / 48000.0).sin() * 0.3).collect();
        sample_clock = want;
        sink.write(tone.into_iter(), 1);
        let next = t0 + Duration::from_secs_f64(frames as f64 / fps as f64);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    sink.stop();
    let written = enc.finish().unwrap();
    assert_eq!(written, total);
    let duration = written as f64 / fps as f64;
    let tracks = tracks.map(|t| {
        let meta = t.finish().unwrap();
        assert_eq!(meta.frames, written, "tracks stay frame-aligned with the composite");
        format!("tracks/{stem}.json")
    });
    let file = format!("seg-{number:03}.mp4");
    encoder::mux_segment(info, &raw, &[wav], duration, 0, &dir.join(&file)).unwrap();
    Segment {
        id: format!("s{number}"),
        number,
        file,
        thumbnail: None,
        raw_video: String::new(),
        raw_audio: vec![],
        duration,
        frames: written,
        trim_start: 0.0,
        trim_end: duration,
        status: SegmentStatus::Ready,
        error: None,
        created_at: chrono::Utc::now(),
        layout_events: vec![],
        tracks,
        original_file: None,
        original_layout_events: None,
        audio_delay_ms: 0,
        canvas: social.then_some(Canvas { width: cw, height: ch }),
        mode: social.then_some(RecordingMode::Social),
    }
}

#[test]
fn record_checkpoints_edit_and_export() {
    let Ok(info) = encoder::detect() else {
        eprintln!("ffmpeg not installed; skipping pipeline test");
        return;
    };
    let base = std::env::temp_dir().join(format!("mero-pipeline-{}", uuid::Uuid::new_v4().simple()));
    std::env::set_var("MERO_DATA_DIR", &base);
    crate::storage::ensure_dirs().unwrap();
    let mut m = SessionManifest::new("pipeline".into(), RecordingMode::Screen, Canvas { width: 640, height: 360 }, 30);
    let dir = crate::storage::session_dir(&m.id);
    std::fs::create_dir_all(dir.join("raw")).unwrap();

    // Three checkpoints (record → pause → resume → pause → resume → stop).
    for (n, secs) in [(1u32, 1.0f64), (2, 0.6), (3, 1.4)] {
        let seg = record_segment_opts(&info, &dir, n, secs, false, n == 1);
        let streams = probe_streams(&dir.join(&seg.file));
        let v = streams.iter().find(|s| s.0 == "video").expect("video stream").1;
        let a = streams.iter().find(|s| s.0 == "audio").expect("audio stream").1;
        assert!((v - secs).abs() < 0.05, "segment {n} video {v} vs {secs}");
        assert!((a - v).abs() < 0.05, "segment {n} audio {a} vs video {v}");
        m.segments.push(seg);
    }
    save_manifest(&dir, &m).unwrap();

    // Delete the middle checkpoint, move the last one first, trim the first one.
    m.remove_segment("s2").unwrap();
    m.reorder(&["s3".into(), "s1".into()]).unwrap();
    m.trim("s1", 0.2, 1.0).unwrap();
    let expected = 1.4 + 0.8;
    assert!((m.total_duration() - expected).abs() < 1e-9);

    for (fit, (w, h)) in [(FitMode::Blur, (360u32, 640u32)), (FitMode::Fit, (640, 360))] {
        let opts = ExportOptions { width: w, height: h, fps: 30, quality: Quality::Standard, encoder: EncoderChoice::Auto, fit, output_path: None };
        let inputs = inputs_for(&m).unwrap();
        assert_eq!(inputs.len(), 2);
        assert!(inputs[0].path.ends_with("seg-003.mp4"));
        let out = base.join(format!("export-{w}x{h}.mp4"));
        let args = build_args(&inputs, &opts, encoder::H264Encoder::X264, &out);
        let mut last = 0.0;
        run_export(&info, &args, expected, &JobHandle::new(), |p, _| last = p).unwrap();
        assert!(last > 0.5, "progress was reported ({last})");
        let streams = probe_streams(&out);
        let v = streams.iter().find(|s| s.0 == "video").expect("export video").1;
        let a = streams.iter().find(|s| s.0 == "audio").expect("export audio").1;
        assert!((v - expected).abs() < 0.1, "export video {v} vs {expected}");
        assert!((a - v).abs() < 0.1, "export audio {a} vs video {v}");
    }

    // Social (portrait, smart viewport) checkpoint encodes at 9:16.
    let seg = record_segment(&info, &dir, 9, 0.8, true);
    assert!(probe_streams(&dir.join(&seg.file)).iter().any(|s| s.0 == "video"));

    // Mode switched while paused: a portrait checkpoint after landscape ones exports to one
    // canvas (each checkpoint is fitted into the output size).
    let mut mixed = m.clone();
    mixed.segments.push(seg);
    assert_eq!(mixed.canvas_of(mixed.segments.last().unwrap()), Canvas { width: 360, height: 640 });
    let opts = ExportOptions { width: 640, height: 360, fps: 30, quality: Quality::Standard, encoder: EncoderChoice::Auto, fit: FitMode::Blur, output_path: None };
    let inputs = inputs_for(&mixed).unwrap();
    assert_eq!(inputs.len(), 3);
    let out = base.join("export-mixed.mp4");
    let total = expected + 0.8;
    run_export(&info, &build_args(&inputs, &opts, encoder::H264Encoder::X264, &out), total, &JobHandle::new(), |_, _| {}).unwrap();
    let streams = probe_streams(&out);
    let v = streams.iter().find(|s| s.0 == "video").expect("mixed export video").1;
    assert!((v - total).abs() < 0.1, "mixed export video {v} vs {total}");

    // Re-layout checkpoint 1 from its source tracks: camera only → the centre of the frame
    // must now be camera content (red channel 200) instead of the screen (red 40).
    let before = center_rgb(&info, &dir.join("seg-001.mp4"));
    assert!((before[0] as i32 - 40).abs() < 25, "screen in the middle before: {before:?}");
    let camera_only = Layout { kind: LayoutKind::CameraOnly, ..Default::default() };
    let m2 = crate::relayout::render_segment(&info, "pipeline", "s1", &camera_only, &|_| {}).unwrap();
    let s1 = m2.segment("s1").unwrap();
    assert_eq!(s1.original_file.as_deref(), Some("seg-001.original.mp4"));
    assert_eq!(s1.layout_events.len(), 1);
    let streams = probe_streams(&dir.join("seg-001.mp4"));
    let v = streams.iter().find(|s| s.0 == "video").unwrap().1;
    let a = streams.iter().find(|s| s.0 == "audio").unwrap().1;
    assert!((v - 1.0).abs() < 0.05 && (a - v).abs() < 0.05, "relayout keeps duration and audio ({v}, {a})");
    let after = center_rgb(&info, &dir.join("seg-001.mp4"));
    assert!((after[0] as i32 - 200).abs() < 25, "camera in the middle after: {after:?}");
    // Revert restores the live composite.
    crate::relayout::RelayoutManager::default().revert(&info, "pipeline", "s1").unwrap();
    let back = center_rgb(&info, &dir.join("seg-001.mp4"));
    assert!((back[0] as i32 - 40).abs() < 25, "reverted: {back:?}");

    // Audio delay: a click at 0.2 s lands at 0.35 s with a 150 ms delay.
    let wav = dir.join("raw/click.wav");
    let sink = WavSink::new();
    sink.start(&wav, 48000, 1).unwrap();
    sink.write((0..48000).map(|n| if (9600..9648).contains(&n) { 0.9f32 } else { 0.0 }), 1);
    sink.stop();
    let vid = dir.join("raw/black.mp4");
    encoder::run(&info.ffmpeg, &["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=64x64:r=30:d=1", "-c:v", "libx264", vid.to_str().unwrap()].map(String::from)).unwrap();
    for (delay, expect) in [(150, 0.35), (-100, 0.1)] {
        let out = dir.join(format!("raw/delay{delay}.mp4"));
        encoder::mux_segment(&info, &vid, &[wav.clone()], 1.0, delay, &out).unwrap();
        let peak = audio_peak_secs(&info, &out);
        assert!((peak - expect).abs() < 0.02, "delay {delay}: click at {peak}");
    }

    std::fs::remove_dir_all(&base).ok();
}

fn center_rgb(info: &encoder::FfmpegInfo, path: &Path) -> [u8; 3] {
    let out = Command::new(&info.ffmpeg)
        .args(["-v", "error", "-ss", "0.2", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", "crop=8:8:(iw-8)/2:(ih-8)/2", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1"])
        .output()
        .unwrap();
    assert!(out.stdout.len() >= 3, "decoded a frame");
    [out.stdout[0], out.stdout[1], out.stdout[2]]
}

fn audio_peak_secs(info: &encoder::FfmpegInfo, path: &Path) -> f64 {
    let out = Command::new(&info.ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1"])
        .output()
        .unwrap();
    let samples: Vec<f32> = out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let (i, _) = samples.iter().enumerate().fold((0, 0f32), |acc, (i, v)| if v.abs() > acc.1 { (i, v.abs()) } else { acc });
    i as f64 / 48000.0
}
