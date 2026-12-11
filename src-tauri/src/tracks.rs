//! Source tracks: while a checkpoint records, the raw screen and camera are also encoded to
//! their own files, frame-aligned with the composited video, plus per-frame metadata (the
//! screen crop used, whether the camera was present). This lets a checkpoint be re-rendered
//! later with a different layout (`relayout.rs`) while the live composite stays the
//! primary, always-available output.

use crate::encoder::{FfmpegInfo, FrameBuf, H264Encoder, SegmentEncoder};
use crate::error::{AppError, AppResult};
use crate::frame::Frame;
use crate::segments::RecordingMode;
use crossbeam_channel::{bounded, Sender};
use fast_image_resize as fr;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackFile {
    /// Relative to the session directory.
    pub file: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMeta {
    pub mode: RecordingMode,
    pub fps: u32,
    pub frames: u64,
    pub screen: Option<TrackFile>,
    pub camera: Option<TrackFile>,
    /// Per frame: screen crop (x, y, w, h) in screen-track pixels; `None` = no screen.
    pub crops: Vec<Option<[f32; 4]>>,
    /// Per frame: 1 when a camera frame was available.
    pub camera_present: Vec<u8>,
    /// Per frame: laser pointer stamps `[u, v, size, alpha]`, relative to that frame's crop.
    #[serde(default)]
    pub laser: Vec<Vec<[f32; 4]>>,
}

impl TrackMeta {
    pub fn load(path: &Path) -> AppResult<Self> {
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }
}

/// Size of the stored screen track for a source of `w`×`h`: high enough to re-crop social
/// viewports, bounded so three live encodes stay real-time.
pub fn screen_track_size(w: u32, h: u32, fps: u32, mode: RecordingMode) -> (u32, u32) {
    let cap = match (mode, fps > 30) {
        (_, true) => 1600,
        (RecordingMode::Social, false) => 2560,
        _ => 1920,
    };
    crate::capture::cap_size(w as f64, h as f64, cap)
}

pub fn camera_track_size(w: u32, h: u32) -> (u32, u32) {
    crate::capture::cap_size(w as f64, h as f64, 1280)
}

struct Job {
    screen: Option<Arc<Frame>>,
    crop: (f64, f64, f64, f64),
    camera: Option<Arc<Frame>>,
    laser: Vec<[f32; 4]>,
    count: u32,
    /// Only repeats the previous frame's pictures and metadata.
    repeat: bool,
}

pub struct TrackWriter {
    tx: Option<Sender<Job>>,
    /// Frames whose job could not be queued (the writer was behind); added to the next job,
    /// which repeats its picture, so the tracks stay frame-aligned with the composite.
    backlog: std::sync::atomic::AtomicU32,
    handle: Option<JoinHandle<AppResult<TrackMeta>>>,
}

pub struct TrackSpec<'a> {
    pub info: &'a FfmpegInfo,
    pub encoder: H264Encoder,
    pub dir: &'a Path,
    pub stem: &'a str,
    pub mode: RecordingMode,
    pub fps: u32,
    pub screen: Option<(u32, u32)>,
    pub camera: Option<(u32, u32)>,
}

impl TrackWriter {
    pub fn start(spec: TrackSpec<'_>) -> AppResult<Self> {
        if spec.screen.is_none() && spec.camera.is_none() {
            return Err(AppError::msg("no sources to track"));
        }
        std::fs::create_dir_all(spec.dir.join("tracks"))?;
        let rel = |kind: &str| format!("tracks/{}.{kind}.mp4", spec.stem);
        let mut screen = None;
        if let Some((w, h)) = spec.screen {
            let f = TrackFile { file: rel("screen"), width: w, height: h };
            let enc = SegmentEncoder::start(spec.info, spec.encoder, w, h, spec.fps, &spec.dir.join(&f.file))?;
            screen = Some((f, enc));
        }
        let mut camera = None;
        if let Some((w, h)) = spec.camera {
            let f = TrackFile { file: rel("camera"), width: w, height: h };
            let enc = SegmentEncoder::start(spec.info, spec.encoder, w, h, spec.fps, &spec.dir.join(&f.file))?;
            camera = Some((f, enc));
        }
        let meta_path = spec.dir.join(format!("tracks/{}.json", spec.stem));
        let (mode, fps) = (spec.mode, spec.fps);
        let (tx, rx) = bounded::<Job>(3);
        let handle = std::thread::Builder::new().name("tracks".into()).spawn(move || {
            crate::platform::set_thread_role(crate::platform::ThreadRole::Capture);
            let mut meta = TrackMeta {
                mode,
                fps,
                frames: 0,
                screen: screen.as_ref().map(|(f, _)| f.clone()),
                camera: camera.as_ref().map(|(f, _)| f.clone()),
                crops: Vec::new(),
                camera_present: Vec::new(),
                laser: Vec::new(),
            };
            let mut resizer = fr::Resizer::new();
            let mut last_screen: Option<FrameBuf> = None;
            let mut last_camera: Option<FrameBuf> = None;
            let mut ok = true;
            let (mut prev_crop, mut prev_cam, mut prev_laser) = (None, 0u8, Vec::new());
            for job in rx.iter() {
                if !ok {
                    continue; // drain so the compositor never blocks on a dead writer
                }
                let mut crop = if job.repeat { prev_crop } else { None };
                if let Some((tf, enc)) = &screen {
                    if let Some(f) = job.screen.as_ref().filter(|_| !job.repeat) {
                        let (buf, c) = fit_into(&mut resizer, f, tf.width, tf.height, job.crop);
                        last_screen = Some(Arc::new(buf));
                        crop = Some(c);
                    }
                    let buf = last_screen.get_or_insert_with(|| Arc::new(black(tf.width, tf.height))).clone();
                    for _ in 0..job.count {
                        ok &= enc.send(buf.clone());
                    }
                }
                let mut cam_present = if job.repeat { prev_cam } else { 0u8 };
                if let Some((tf, enc)) = &camera {
                    if let Some(f) = job.camera.as_ref().filter(|_| !job.repeat) {
                        last_camera = Some(Arc::new(stretch(&mut resizer, f, tf.width, tf.height)));
                        cam_present = 1;
                    }
                    let buf = last_camera.get_or_insert_with(|| Arc::new(black(tf.width, tf.height))).clone();
                    for _ in 0..job.count {
                        ok &= enc.send(buf.clone());
                    }
                }
                let laser = if job.repeat { prev_laser.clone() } else { job.laser };
                for _ in 0..job.count {
                    meta.crops.push(crop);
                    meta.camera_present.push(cam_present);
                    meta.laser.push(laser.clone());
                }
                (prev_crop, prev_cam, prev_laser) = (crop, cam_present, laser);
                meta.frames += job.count as u64;
            }
            let mut err = None;
            for (_, enc) in screen.into_iter().chain(camera) {
                if let Err(e) = enc.finish() {
                    err = Some(e);
                }
            }
            if let Some(e) = err {
                return Err(e);
            }
            if !ok {
                return Err(AppError::msg("track encoder stopped"));
            }
            let tmp = meta_path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&meta)?)?;
            std::fs::rename(&tmp, &meta_path)?;
            Ok(meta)
        })?;
        Ok(Self { tx: Some(tx), backlog: Default::default(), handle: Some(handle) })
    }

    /// Queue the sources behind `count` composited frames. Never blocks the compositor: when
    /// the writer is behind, the frames are carried over to the next push (which then holds
    /// its picture a little longer in the tracks only). False once the writer has stopped.
    pub fn push(&self, screen: Option<Arc<Frame>>, crop: (f64, f64, f64, f64), camera: Option<Arc<Frame>>, laser: Vec<[f32; 4]>, count: u32) -> bool {
        use std::sync::atomic::Ordering;
        let Some(tx) = &self.tx else { return false };
        let count = count + self.backlog.swap(0, Ordering::Relaxed);
        match tx.try_send(Job { screen, crop, camera, laser, count, repeat: false }) {
            Ok(()) => true,
            Err(crossbeam_channel::TrySendError::Full(job)) => {
                self.backlog.fetch_add(job.count, Ordering::Relaxed);
                true
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
        }
    }

    pub fn finish(mut self) -> AppResult<TrackMeta> {
        // Frames still owed to the tracks: repeat the last picture so the lengths match.
        let owed = self.backlog.swap(0, std::sync::atomic::Ordering::Relaxed);
        if let (Some(tx), true) = (&self.tx, owed > 0) {
            let _ = tx.send(Job { screen: None, crop: (0.0, 0.0, 0.0, 0.0), camera: None, laser: Vec::new(), count: owed, repeat: true });
        }
        drop(self.tx.take());
        match self.handle.take() {
            Some(h) => h.join().map_err(|_| AppError::msg("track writer panicked"))?,
            None => Err(AppError::msg("track writer already finished")),
        }
    }
}

impl Drop for TrackWriter {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn track_files(dir: &Path, stem: &str) -> Vec<PathBuf> {
    ["screen.mp4", "camera.mp4", "json", "json.tmp"].iter().map(|k| dir.join(format!("tracks/{stem}.{k}"))).collect()
}

fn black(w: u32, h: u32) -> Vec<u8> {
    let mut v = vec![0u8; (w * h * 4) as usize];
    for px in v.chunks_exact_mut(4) {
        px[3] = 255;
    }
    v
}

/// Letterbox `f` into a `tw`×`th` buffer; returns the buffer and `crop` (frame pixels)
/// mapped into track pixels.
fn fit_into(resizer: &mut fr::Resizer, f: &Frame, tw: u32, th: u32, crop: (f64, f64, f64, f64)) -> (Vec<u8>, [f32; 4]) {
    let s = (tw as f64 / f.width as f64).min(th as f64 / f.height as f64);
    let dw = ((f.width as f64 * s).round() as u32).clamp(1, tw);
    let dh = ((f.height as f64 * s).round() as u32).clamp(1, th);
    let (ox, oy) = ((tw - dw) / 2, (th - dh) / 2);
    let mapped = [(ox as f64 + crop.0 * s) as f32, (oy as f64 + crop.1 * s) as f32, (crop.2 * s) as f32, (crop.3 * s) as f32];
    let scaled = if (dw, dh) == (f.width, f.height) { f.data.clone() } else { resize(resizer, f, dw, dh) };
    if (dw, dh) == (tw, th) {
        return (scaled, mapped);
    }
    let mut out = black(tw, th);
    let row = (dw * 4) as usize;
    for y in 0..dh as usize {
        let d = ((oy as usize + y) * tw as usize + ox as usize) * 4;
        out[d..d + row].copy_from_slice(&scaled[y * row..(y + 1) * row]);
    }
    (out, mapped)
}

fn stretch(resizer: &mut fr::Resizer, f: &Frame, tw: u32, th: u32) -> Vec<u8> {
    if (f.width, f.height) == (tw, th) {
        return f.data.clone();
    }
    resize(resizer, f, tw, th)
}

fn resize(resizer: &mut fr::Resizer, f: &Frame, w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    if let (Ok(src), Ok(mut dst)) = (
        fr::images::ImageRef::new(f.width, f.height, &f.data, fr::PixelType::U8x4),
        fr::images::Image::from_slice_u8(w, h, &mut out, fr::PixelType::U8x4),
    ) {
        let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
        let _ = resizer.resize(&src, &mut dst, &opts);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_maps_crop_into_letterbox() {
        let mut r = fr::Resizer::new();
        let f = Frame::new(400, 100, vec![200u8; 400 * 100 * 4]);
        let (buf, c) = fit_into(&mut r, &f, 200, 100, (100.0, 0.0, 200.0, 100.0));
        assert_eq!(buf.len(), 200 * 100 * 4);
        // 400x100 into 200x100 → scale 0.5, content 200x50 at y=25
        assert_eq!(c, [50.0, 25.0, 100.0, 50.0]);
        assert_eq!(&buf[0..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn track_sizes() {
        assert_eq!(screen_track_size(3024, 1964, 30, RecordingMode::Screen).0, 1920);
        assert_eq!(screen_track_size(3024, 1964, 30, RecordingMode::Social).0, 2560);
        assert_eq!(screen_track_size(3024, 1964, 60, RecordingMode::Social).0, 1600);
        assert_eq!(camera_track_size(1920, 1080), (1280, 720));
    }
}
