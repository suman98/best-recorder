//! Visual check sheets for tuning the look of avatars and effects (not run by default):
//!
//! ```sh
//! MERO_FACE_PREVIEW_OUT=/tmp/face MERO_FACE_SAMPLE=portrait.jpg \
//!     cargo test --release --lib face::preview_tests -- --ignored --nocapture
//! ```

use super::avatar::{presets, AvatarPose, AvatarRenderer, RenderOptions};
use super::expression::{Expression, Mood};
use super::pipeline::{FaceOutput, FacePipeline, FaceShared};
use super::{AvatarPlacement, FaceEffects, FaceMode, FaceSettings, Vec2};
use crate::frame::Frame;
use image::ImageEncoder;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn out_dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("MERO_FACE_PREVIEW_OUT").ok()?);
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

struct Sheet {
    w: u32,
    h: u32,
    cols: u32,
    data: Vec<u8>,
    n: u32,
    tw: u32,
    th: u32,
}

impl Sheet {
    fn new(cols: u32, rows: u32, tw: u32, th: u32) -> Self {
        let (w, h) = (cols * tw, rows * th);
        Self { w, h, cols, data: vec![255u8; (w * h * 4) as usize], n: 0, tw, th }
    }
    fn push(&mut self, f: &Frame) {
        let (cx, cy) = ((self.n % self.cols) * self.tw, (self.n / self.cols) * self.th);
        self.n += 1;
        // Nearest-neighbor fit into the tile.
        for y in 0..self.th {
            for x in 0..self.tw {
                let sx = (x as u64 * f.width as u64 / self.tw as u64) as usize;
                let sy = (y as u64 * f.height as u64 / self.th as u64) as usize;
                let s = (sy * f.width as usize + sx) * 4;
                let d = (((cy + y) * self.w + cx + x) * 4) as usize;
                if d + 4 <= self.data.len() {
                    self.data[d] = f.data[s + 2];
                    self.data[d + 1] = f.data[s + 1];
                    self.data[d + 2] = f.data[s];
                    self.data[d + 3] = 255;
                }
            }
        }
    }
    fn save(&self, path: &Path) {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&self.data, self.w, self.h, image::ExtendedColorType::Rgba8).unwrap();
        std::fs::write(path, png).unwrap();
        eprintln!("wrote {}", path.display());
    }
}

#[test]
#[ignore]
fn avatar_gallery() {
    let Some(dir) = out_dir() else { return };
    let (w, h) = (480u32, 360u32);
    let poses: [(f32, f32, f32, Expression); 5] = [
        (0.0, 0.0, 0.0, Expression::default()),
        (-0.5, 0.0, 0.0, Expression { smile: 0.8, mouth_open: 0.3, ..Default::default() }),
        (0.5, -0.15, 0.0, Expression { mouth_open: 0.9, brow_a: 0.8, brow_b: 0.8, mood: Mood::Surprised, mood_strength: 1.0, ..Default::default() }),
        (0.2, 0.25, 0.18, Expression { blink_a: 1.0, blink_b: 1.0, smile: 0.5, mood: Mood::Happy, mood_strength: 1.0, ..Default::default() }),
        (-0.2, 0.0, -0.1, Expression { brow_a: -0.9, brow_b: -0.9, smile: -0.6, gaze_x: 0.8, mood: Mood::Angry, mood_strength: 1.0, ..Default::default() }),
    ];
    let all = presets();
    for (part, chunk) in all.chunks(8).enumerate() {
        let mut sheet = Sheet::new(poses.len() as u32, chunk.len() as u32, w / 2, h / 2);
        let mut r = AvatarRenderer::new();
        for a in chunk {
            for (yaw, pitch, roll, e) in poses {
                let pose = AvatarPose { yaw, pitch, roll, center: Vec2::new(w as f32 / 2.0, h as f32 * 0.42), radius: h as f32 * 0.2 };
                let opts = RenderOptions { placement: AvatarPlacement::Character, outlines: false, overlays: true, mirror: false, time: 0.4 };
                let t = Instant::now();
                let (f, _) = r.render(a, pose, e, &opts, w, h, None).unwrap();
                if yaw == 0.0 {
                    eprintln!("{}: {:.1} ms", a.id, t.elapsed().as_secs_f64() * 1000.0);
                }
                if std::env::var("MERO_FACE_PREVIEW_ALL").is_ok() {
                    let mut one = Sheet::new(1, 1, w, h);
                    one.push(&f);
                    one.save(&dir.join(format!("{}-{:+.1}.png", a.id.trim_start_matches("preset:"), yaw)));
                }
                sheet.push(&f);
            }
        }
        sheet.save(&dir.join(format!("avatars-{part}.png")));
    }
}

fn load_sample() -> Option<Frame> {
    let path = std::env::var("MERO_FACE_SAMPLE").ok()?;
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    // Camera-like size.
    let scale = 1280.0 / w.max(h) as f32;
    let img = image::imageops::resize(&img, (w as f32 * scale) as u32, (h as f32 * scale) as u32, image::imageops::FilterType::Triangle);
    let (w, h) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(Frame::new(w, h, data))
}

#[test]
#[ignore]
fn effects_on_sample() {
    let (Some(dir), Some(frame)) = (out_dir(), load_sample()) else { return };
    let base = FaceSettings::default();
    let fx = |f: FaceEffects| FaceSettings { effects: f, ..base.clone() };
    let cases: Vec<(&str, FaceSettings)> = vec![
        ("original", base.clone()),
        ("cartoon", FaceSettings { mode: FaceMode::Cartoon, ..base.clone() }),
        ("anime-eyes", fx(FaceEffects { anime_eyes: 1.0, ..Default::default() })),
        ("smooth-skin", fx(FaceEffects { smooth_skin: 1.0, ..Default::default() })),
        ("enhance", fx(FaceEffects { enhance: 1.0, ..Default::default() })),
        ("lighting", fx(FaceEffects { lighting: 1.0, ..Default::default() })),
        ("outlines", fx(FaceEffects { outlines: true, ..Default::default() })),
        ("shading", fx(FaceEffects { cartoon_shading: 1.0, ..Default::default() })),
        ("face-nova", FaceSettings { mode: FaceMode::Avatar3d, placement: AvatarPlacement::Face, ..base.clone() }),
        ("face-sakura", FaceSettings { mode: FaceMode::Anime, placement: AvatarPlacement::Face, ..base.clone() }),
        ("face-mochi", FaceSettings { mode: FaceMode::Character, placement: AvatarPlacement::Face, ..base.clone() }),
        ("char-nova", FaceSettings { mode: FaceMode::Avatar3d, ..base.clone() }),
    ];
    let mut sheet = Sheet::new(4, cases.len().div_ceil(4) as u32, frame.width / 2, frame.height / 2);
    for (name, s) in cases {
        let mut p = FacePipeline::new(FaceShared::new());
        // Let the tracker load and settle (and the cross-fade from the camera finish).
        let t = Instant::now();
        let mut out = None;
        let mut n = 0;
        while t.elapsed().as_secs_f32() < 8.0 {
            let r = p.process(&frame, &s, false);
            n += 1;
            let st = p_status(&p);
            if n > 3 && !matches!(st.tracking, super::pipeline::TrackState::Loading) && t.elapsed().as_secs_f32() > 0.6 {
                out = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        // Time one steady-state frame.
        let t1 = Instant::now();
        let r = p.process(&frame, &s, false);
        let ms = t1.elapsed().as_secs_f64() * 1000.0;
        let st = p_status(&p);
        eprintln!("{name}: {ms:.1} ms/frame (track {:.1}, render {:.1}) {:?} {:?}", st.track_ms, st.render_ms, st.tracking, st.showing);
        let _ = out;
        match r {
            FaceOutput::Passthrough => sheet.push(&frame),
            FaceOutput::Processed { frame: f, .. } => {
                sheet.push(&f);
                let mut one = Sheet::new(1, 1, f.width, f.height);
                one.push(&f);
                one.save(&dir.join(format!("{name}.png")));
            }
        }
    }
    sheet.save(&dir.join("effects.png"));
}

fn p_status(p: &FacePipeline) -> super::pipeline::FaceStatus {
    p.shared().status()
}

/// Closed loop: render an avatar at known angles, track it with MediaPipe, and print what
/// the tracker measures (it should read back the angles the renderer used).
#[test]
#[ignore]
fn pose_loop() {
    use super::detection::create_engine;
    use super::expression::measure;
    use super::tracking::estimate_angles_2d;
    use super::TrackingEngine;
    let mut eng = match create_engine(TrackingEngine::MediaPipe) {
        Ok(e) => e,
        Err(e) => return eprintln!("no engine: {e}"),
    };
    let dir = out_dir();
    let (w, h) = (640u32, 480u32);
    let mut r = AvatarRenderer::new();
    let ids = ["preset:nova", "preset:marcus"];
    let all = presets();
    let mut sheet = Sheet::new(5, 4, w / 2, h / 2);
    let mut track = |f: &Frame, label: &str, truth: Option<(f32, f32, f32)>| {
        eng.reset();
        let _ = eng.detect(f);
        let Some(o) = eng.detect(f) else { return eprintln!("{label}: no face") };
        let a = o.angles.unwrap_or_default();
        let a2 = estimate_angles_2d(&o.regions, 0.55);
        let m = measure(&o.regions, a.yaw, a.pitch);
        let t = truth.map(|(y, p, r)| format!("true y{y:+.2} p{p:+.2} r{r:+.2} | ")).unwrap_or_default();
        eprintln!(
            "{label:>22}: {t}mesh y{:+.2} p{:+.2} r{:+.2} | 2d y{:+.2} p{:+.2} | gap {:.2}",
            a.yaw,
            a.pitch,
            a.roll,
            a2.yaw,
            a2.pitch,
            m.map_or(-1.0, |m| m.mouth_gap)
        );
    };
    for id in ids {
        let a = all.iter().find(|a| a.id == id).unwrap();
        let cases: [(f32, f32, f32, f32); 10] = [
            (0.0, 0.0, 0.0, 0.0),
            (0.3, 0.0, 0.0, 0.0),
            (-0.3, 0.0, 0.0, 0.0),
            (0.6, 0.0, 0.0, 0.0),
            (-0.6, 0.0, 0.0, 0.0),
            (0.0, 0.25, 0.0, 0.0),
            (0.0, -0.25, 0.0, 0.0),
            (0.0, 0.0, 0.3, 0.0),
            (0.0, 0.0, 0.0, 0.5),
            (0.0, 0.0, 0.0, 1.0),
        ];
        for (yaw, pitch, roll, mouth) in cases {
            let pose = AvatarPose { yaw, pitch, roll, center: Vec2::new(w as f32 / 2.0, h as f32 * 0.45), radius: h as f32 * 0.22 };
            let opts = RenderOptions { placement: AvatarPlacement::Character, outlines: false, overlays: false, mirror: false, time: 0.4 };
            let e = Expression { mouth_open: mouth, ..Default::default() };
            let (f, _) = r.render(a, pose, e, &opts, w, h, None).unwrap();
            track(&f, &format!("{} m{mouth:.1}", id.trim_start_matches("preset:")), Some((yaw, pitch, roll)));
            if id == "preset:nova" || mouth == 0.0 {
                sheet.push(&f);
            }
        }
    }
    if let Some(f) = load_sample() {
        track(&f, "sample", None);
        let mut m = Frame::new(f.width, f.height, f.data.clone());
        let wd = m.width as usize;
        for row in m.data.chunks_exact_mut(wd * 4) {
            for x in 0..wd / 2 {
                for c in 0..4 {
                    row.swap(x * 4 + c, (wd - 1 - x) * 4 + c);
                }
            }
        }
        track(&m, "sample mirrored", None);
    }
    if let Some(d) = dir {
        sheet.save(&d.join("pose-loop.png"));
    }
}

/// Avatars driven by lip shapes (closed, smiling, talking, wide open, smirk).
#[test]
#[ignore]
fn mouth_sheet() {
    use super::expression::{MouthShape, LIP_RING, LIP_SAMPLES};
    let Some(dir) = out_dir() else { return };
    let (w, h) = (360u32, 300u32);
    // Bend a neutral mouth: corner lift (+ = up), opening, width, asymmetry.
    let shape = |lift: f32, open: f32, width: f32, skew: f32| {
        let mut m = MouthShape::neutral();
        for c in [&mut m.outer, &mut m.inner] {
            for (i, p) in c.iter_mut().enumerate() {
                let x = p.x;
                let corner = x.abs().powi(3);
                p.x *= width;
                p.y -= lift * corner * (1.0 + skew * x.signum());
                let _ = i;
            }
        }
        for i in 0..LIP_SAMPLES {
            let t = (i + 1) as f32 / (LIP_SAMPLES + 1) as f32;
            let bump = (t * std::f32::consts::PI).sin().powf(0.7);
            m.inner[1 + i].y -= 0.15 * open * bump;
            m.inner[LIP_RING - 1 - i].y += 0.85 * open * bump;
            m.outer[1 + i].y -= 0.15 * open * bump;
            m.outer[LIP_RING - 1 - i].y += 0.85 * open * bump;
        }
        m
    };
    let mouths = [shape(0.0, 0.0, 1.0, 0.0), shape(0.35, 0.0, 1.15, 0.0), shape(0.1, 0.35, 1.0, 0.0), shape(0.0, 1.0, 0.75, 0.0), shape(0.25, 0.15, 1.05, 0.8)];
    let all = presets();
    let ids = ["preset:nova", "preset:marcus", "preset:sakura", "preset:river", "preset:mochi", "preset:bruno", "preset:zib"];
    let mut sheet = Sheet::new(mouths.len() as u32, ids.len() as u32, w, h);
    let mut r = AvatarRenderer::new();
    for id in ids {
        let a = all.iter().find(|a| a.id == id).unwrap();
        for (k, m) in mouths.iter().enumerate() {
            let yaw = if k == 4 { 0.35 } else { 0.0 };
            let pose = AvatarPose { yaw, pitch: 0.0, roll: 0.0, center: Vec2::new(w as f32 / 2.0, h as f32 * 0.4), radius: h as f32 * 0.3 };
            let opts = RenderOptions { placement: AvatarPlacement::Character, outlines: false, overlays: false, mirror: false, time: 0.4 };
            let e = Expression { mouth: Some(*m), mouth_open: (m.gap() * 0.8).min(1.0), ..Default::default() };
            let (f, _) = r.render(a, pose, e, &opts, w, h, None).unwrap();
            sheet.push(&f);
        }
    }
    sheet.save(&dir.join("mouths.png"));
}
