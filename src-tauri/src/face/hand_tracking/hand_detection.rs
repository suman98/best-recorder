//! Hand detection: MediaPipe's palm detector (BlazePalm) finds hands, and a two-stage engine
//! tracks them frame to frame.
//!
//! As in MediaPipe's own hand graph, the palm detector only runs to (re)acquire hands: once a
//! hand is found, each frame's 21 landmarks give the crop for the next frame, so a tracked hand
//! costs one landmark pass per frame. The detector runs again only while fewer hands are
//! tracked than wanted, and then only every few frames (it costs more than a landmark pass).
//!
//! Coordinates are frame pixels; frames are not mirrored here (mirroring happens in the
//! compositor), so the subject's right hand usually appears on the image's left.

use super::landmarks::{roi_from_landmarks, HandLandmarker, LandmarkResult, LANDMARK_FILE};
use super::{DetectOptions, HandEngine, HandObservation};
use crate::face::detection::{find_models, load_plan, plain, sample_square, sigmoid, Plan, Roi};
use crate::face::Vec2;
use crate::frame::Frame;
use std::path::{Path, PathBuf};
use tract_onnx::prelude::*;

pub const PALM_FILE: &str = "hand_detector.onnx";
const PALM_SIZE: usize = 256;
/// Overlap above which two palm candidates are the same palm (weighted NMS).
const NMS_IOU: f32 = 0.3;

/// Directory holding the MediaPipe hand models, if installed (same places as the face
/// models).
pub fn models_dir() -> Option<PathBuf> {
    find_models(&[PALM_FILE, LANDMARK_FILE])
}

/// Create the hand engine; `Err` explains why none is available.
pub fn create_engine() -> Result<Box<dyn HandEngine>, String> {
    let dir = models_dir().ok_or_else(|| "MediaPipe hand models are not installed (run `node scripts/fetch-face-models.mjs`)".to_string())?;
    MediaPipeHands::load(&dir).map(|e| Box::new(e) as Box<dyn HandEngine>).map_err(|e| format!("MediaPipe hand models failed to load: {e}"))
}

/// One palm found by the detector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PalmDetection {
    pub score: f32,
    /// Box center and side in frame pixels.
    pub center: Vec2,
    pub size: f32,
    /// Wrist center, index / middle / ring / pinky knuckles, thumb base, thumb knuckle.
    pub keypoints: [Vec2; 7],
}

/// BlazePalm (256) SSD anchors: 32×32 cells × 2, 16×16 cells × 2, then 8×8 cells × 6
/// (three stride-32 layers merged), unit size. 2944 in all.
pub fn palm_anchors() -> Vec<(f32, f32)> {
    let mut a = Vec::with_capacity(2944);
    for (grid, per) in [(32usize, 2usize), (16, 2), (8, 6)] {
        for y in 0..grid {
            for x in 0..grid {
                for _ in 0..per {
                    a.push(((x as f32 + 0.5) / grid as f32, (y as f32 + 0.5) / grid as f32));
                }
            }
        }
    }
    a
}

/// A candidate in normalized detector-input coordinates: score, then [cx, cy, w, h, kx0, ky0, …].
type Candidate = (f32, [f32; 18]);

/// Decode raw detector outputs (18 values and one logit per anchor) into candidates above
/// `threshold`.
pub fn decode(coords: &[f32], logits: &[f32], anchors: &[(f32, f32)], threshold: f32) -> Vec<Candidate> {
    let s = PALM_SIZE as f32;
    let n = anchors.len().min(logits.len()).min(coords.len() / 18);
    let mut out = Vec::new();
    for i in 0..n {
        let score = sigmoid(logits[i]);
        if score < threshold {
            continue;
        }
        let (ax, ay) = anchors[i];
        let r = &coords[i * 18..i * 18 + 18];
        let mut v = [0f32; 18];
        v[0] = r[0] / s + ax;
        v[1] = r[1] / s + ay;
        v[2] = r[2] / s;
        v[3] = r[3] / s;
        for k in 0..7 {
            v[4 + 2 * k] = r[4 + 2 * k] / s + ax;
            v[5 + 2 * k] = r[5 + 2 * k] / s + ay;
        }
        if v.iter().all(|x| x.is_finite()) && v[2] > 0.0 && v[3] > 0.0 {
            out.push((score, v));
        }
    }
    out
}

fn iou(a: &[f32; 18], b: &[f32; 18]) -> f32 {
    let (ax0, ay0, ax1, ay1) = (a[0] - a[2] / 2.0, a[1] - a[3] / 2.0, a[0] + a[2] / 2.0, a[1] + a[3] / 2.0);
    let (bx0, by0, bx1, by1) = (b[0] - b[2] / 2.0, b[1] - b[3] / 2.0, b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
    let iw = (ax1.min(bx1) - ax0.max(bx0)).max(0.0);
    let ih = (ay1.min(by1) - ay0.max(by0)).max(0.0);
    let inter = iw * ih;
    let union = a[2] * a[3] + b[2] * b[3] - inter;
    if union > 0.0 {
        inter / union
    } else {
        0.0
    }
}

/// MediaPipe's weighted non-maximum suppression: each kept palm is the score-weighted mean of
/// the candidates overlapping it (steadier than keeping the single best box).
pub fn weighted_nms(mut cands: Vec<Candidate>, max: usize) -> Vec<Candidate> {
    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = Vec::new();
    while let Some(&(score, best)) = cands.first() {
        if out.len() >= max {
            break;
        }
        let (group, rest): (Vec<Candidate>, Vec<Candidate>) = cands.into_iter().partition(|c| iou(&c.1, &best) > NMS_IOU);
        let total: f32 = group.iter().map(|c| c.0).sum();
        let mut v = [0f32; 18];
        for (s, c) in &group {
            for k in 0..18 {
                v[k] += c[k] * s / total;
            }
        }
        out.push((score, v));
        cands = rest;
    }
    out
}

pub struct PalmDetector {
    plan: Plan,
    anchors: Vec<(f32, f32)>,
    input: Vec<f32>,
}

impl PalmDetector {
    pub fn load(path: &Path) -> TractResult<Self> {
        Ok(Self { plan: load_plan(path, PALM_SIZE)?, anchors: palm_anchors(), input: Vec::new() })
    }

    /// Full-frame pass: up to `max` palms scoring at least `threshold`, best first.
    pub fn detect(&mut self, frame: &Frame, threshold: f32, max: usize) -> Vec<PalmDetection> {
        let (w, h) = (frame.width as f32, frame.height as f32);
        let side = w.max(h);
        let letterbox = Roi { center: Vec2::new(w / 2.0, h / 2.0), side, angle: 0.0 };
        sample_square(frame, letterbox, PALM_SIZE, &mut self.input);
        let Ok(input) = Tensor::from_shape(&[1, 3, PALM_SIZE, PALM_SIZE], &self.input) else { return vec![] };
        let out = match self.plan.run(tvec!(input.into())) {
            Ok(o) => o,
            Err(e) => {
                log::warn!("palm detector failed: {e}");
                return vec![];
            }
        };
        let (mut coords, mut logits) = (None, None);
        for o in out.iter() {
            let Ok(data) = plain(o) else { continue };
            if o.shape().last() == Some(&18) {
                coords = Some(data);
            } else {
                logits = Some(data);
            }
        }
        let (Some(coords), Some(logits)) = (coords, logits) else { return vec![] };
        let to_frame = |nx: f32, ny: f32| Vec2::new(letterbox.center.x + (nx - 0.5) * side, letterbox.center.y + (ny - 0.5) * side);
        weighted_nms(decode(&coords, &logits, &self.anchors, threshold), max)
            .into_iter()
            .map(|(score, v)| PalmDetection {
                score,
                center: to_frame(v[0], v[1]),
                size: v[2].max(v[3]) * side,
                keypoints: std::array::from_fn(|k| to_frame(v[4 + 2 * k], v[5 + 2 * k])),
            })
            .collect()
    }
}

/// The hand crop for a palm (MediaPipe's palm → hand rect): turned so the fingers point up,
/// pushed half a palm toward the fingers, 2.6 palms wide.
pub fn hand_roi(d: &PalmDetection) -> Roi {
    let (wrist, middle) = (d.keypoints[0], d.keypoints[2]);
    let dir = (middle - wrist).norm();
    Roi { center: d.center + dir * (0.5 * d.size), side: d.size * 2.6, angle: dir.x.atan2(-dir.y) }
}

/// Two crops on the same hand (a palm re-detected next to a tracked hand).
fn same_hand(a: &Roi, b: &Roi) -> bool {
    a.center.dist(b.center) < 0.35 * a.side.max(b.side)
}

/// MediaPipe palm detection + hand landmarks, with per-hand crop tracking.
pub struct MediaPipeHands {
    palm: PalmDetector,
    marker: HandLandmarker,
    rois: Vec<Roi>,
    /// Frames until the palm detector may run again while hands are missing.
    cooldown: u32,
    /// Landmark input buffers for two hands run at once.
    scratch: [Vec<f32>; 2],
}

impl MediaPipeHands {
    pub fn load(dir: &Path) -> TractResult<Self> {
        let t = std::time::Instant::now();
        let palm = PalmDetector::load(&dir.join(PALM_FILE))?;
        let marker = HandLandmarker::load(&dir.join(LANDMARK_FILE))?;
        log::info!("hands: MediaPipe models loaded from {} in {:.0} ms", dir.display(), t.elapsed().as_secs_f64() * 1000.0);
        Ok(Self { palm, marker, rois: Vec::new(), cooldown: 0, scratch: [Vec::new(), Vec::new()] })
    }
}

impl MediaPipeHands {
    /// One landmark pass per crop; with two hands the second runs on a helper thread at the
    /// same time, so tracking both costs about as long as tracking one.
    fn landmarks(&mut self, frame: &Frame, rois: &[Roi]) -> Vec<Option<LandmarkResult>> {
        if let [a, b] = rois {
            let marker = &self.marker;
            let [own, other] = &mut self.scratch;
            let pair = std::thread::scope(|sc| {
                let helper = std::thread::Builder::new().name("hand-landmarks".into()).spawn_scoped(sc, || marker.run_with(frame, *b, other)).ok()?;
                let ra = marker.run_with(frame, *a, own);
                Some(vec![ra, helper.join().ok().flatten()])
            });
            if let Some(pair) = pair {
                return pair;
            }
        }
        rois.iter().map(|r| self.marker.run(frame, *r)).collect()
    }
}

impl HandEngine for MediaPipeHands {
    fn name(&self) -> &'static str {
        "MediaPipe Hands"
    }

    fn detect(&mut self, frame: &Frame, opts: &DetectOptions) -> Vec<HandObservation> {
        let max = opts.max_hands.clamp(1, 2);
        let s = opts.sensitivity.clamp(0.0, 1.0);
        let palm_threshold = 0.7 + (0.4 - 0.7) * s;
        let presence = 0.65 + (0.35 - 0.65) * s;
        // Find hands when fewer are tracked than wanted (every 2nd frame with none, every
        // 6th while looking for a second hand).
        if self.rois.len() < max {
            if self.cooldown == 0 {
                for d in self.palm.detect(frame, palm_threshold, max) {
                    let roi = hand_roi(&d);
                    if self.rois.len() < max && !self.rois.iter().any(|r| same_hand(r, &roi)) {
                        self.rois.push(roi);
                    }
                }
                self.cooldown = if self.rois.is_empty() { 1 } else { 5 };
            } else {
                self.cooldown -= 1;
            }
        }
        let rois = std::mem::take(&mut self.rois);
        let results = self.landmarks(frame, &rois);
        let mut found: Vec<(Roi, HandObservation)> = Vec::new();
        for r in results {
            let Some(r) = r.filter(|r| r.score >= presence) else { continue };
            if !super::landmarks::plausible(&r.points, frame.width, frame.height) {
                continue;
            }
            let next = roi_from_landmarks(&r.points);
            // Two crops that drifted onto the same hand: keep the surer one.
            if let Some(i) = found.iter().position(|(n, _)| same_hand(n, &next)) {
                if found[i].1.score >= r.score {
                    continue;
                }
                found.remove(i);
            }
            found.push((next, HandObservation { score: r.score, right: r.right, landmarks: r.points }));
        }
        self.rois = found.iter().map(|(r, _)| *r).filter(|r| r.side > 8.0 && r.side.is_finite()).collect();
        found.into_iter().map(|(_, o)| o).collect()
    }

    fn reset(&mut self) {
        self.rois.clear();
        self.cooldown = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_match_blazepalm_heads() {
        let a = palm_anchors();
        assert_eq!(a.len(), 2944);
        assert_eq!(a[0], (0.5 / 32.0, 0.5 / 32.0));
        assert_eq!(a[2048], (0.5 / 16.0, 0.5 / 16.0));
        assert_eq!(a[2560], (0.5 / 8.0, 0.5 / 8.0));
        assert_eq!(a[2943], (7.5 / 8.0, 7.5 / 8.0));
    }

    #[test]
    fn decode_and_nms_merge_overlapping_palms() {
        let anchors = vec![(0.5, 0.5), (0.5, 0.5), (0.1, 0.1)];
        let mut coords = vec![0f32; 3 * 18];
        // Two overlapping boxes around the center, one far away.
        for (i, dx) in [(0usize, 0.0f32), (1, 2.56)] {
            coords[i * 18] = dx;
            coords[i * 18 + 2] = 64.0;
            coords[i * 18 + 3] = 64.0;
        }
        coords[2 * 18 + 2] = 32.0;
        coords[2 * 18 + 3] = 32.0;
        let logits = [3.0, 1.0, 2.0];
        let c = decode(&coords, &logits, &anchors, 0.5);
        assert_eq!(c.len(), 3);
        assert!((c[0].1[2] - 0.25).abs() < 1e-6, "box size normalized: {:?}", c[0].1);
        let kept = weighted_nms(c, 2);
        assert_eq!(kept.len(), 2);
        assert!(kept[0].1[0] > 0.5 && kept[0].1[0] < 0.51, "weighted toward the surer box: {}", kept[0].1[0]);
        assert!((kept[1].1[0] - 0.1).abs() < 1e-6);
        assert_eq!(weighted_nms(decode(&coords, &logits, &anchors, 0.5), 1).len(), 1);
    }

    #[test]
    fn hand_crop_points_the_fingers_up() {
        let mut d = PalmDetection { score: 0.9, center: Vec2::new(100.0, 100.0), size: 40.0, keypoints: [Vec2::ZERO; 7] };
        // Fingers up: wrist below the middle knuckle.
        d.keypoints[0] = Vec2::new(100.0, 120.0);
        d.keypoints[2] = Vec2::new(100.0, 85.0);
        let r = hand_roi(&d);
        assert!(r.angle.abs() < 1e-5 && (r.center.y - 80.0).abs() < 1e-3 && (r.side - 104.0).abs() < 1e-3, "{r:?}");
        // Fingers to the image right: the crop turns a quarter clockwise.
        d.keypoints[0] = Vec2::new(80.0, 100.0);
        d.keypoints[2] = Vec2::new(115.0, 100.0);
        let r = hand_roi(&d);
        assert!((r.angle - std::f32::consts::FRAC_PI_2).abs() < 1e-5 && (r.center.x - 120.0).abs() < 1e-3, "{r:?}");
    }

    /// The shipped models load and run, and find no hand in flat grey.
    #[test]
    fn mediapipe_hand_models_load_and_run() {
        let Some(dir) = models_dir() else {
            eprintln!("hand models not installed; skipping");
            return;
        };
        let mut e = MediaPipeHands::load(&dir).expect("load");
        let f = Frame::new(320, 180, vec![128u8; 320 * 180 * 4]);
        assert!(e.palm.detect(&f, 0.5, 2).is_empty());
        let r = e.marker.run(&f, Roi { center: Vec2::new(160.0, 90.0), side: 120.0, angle: 0.0 }).expect("landmarks run");
        assert!(r.score < 0.5, "no hand in grey: {}", r.score);
        assert!(e.detect(&f, &DetectOptions { max_hands: 2, sensitivity: 0.5 }).is_empty());
    }

    /// End-to-end on a real photo when one is given (`MERO_HAND_SAMPLE=/path/to/hand.jpg`):
    /// MediaPipe's sample of a raised left hand, palm toward the camera.
    #[test]
    fn sample_photo_finds_a_left_hand() {
        let (Some(dir), Ok(path)) = (models_dir(), std::env::var("MERO_HAND_SAMPLE")) else {
            eprintln!("no MERO_HAND_SAMPLE; skipping");
            return;
        };
        let img = image::open(&path).expect("sample").to_rgba8();
        let img = image::imageops::resize(&img, 720, 960, image::imageops::FilterType::Triangle);
        let (w, h) = img.dimensions();
        let mut data = img.into_raw();
        for px in data.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let frame = Frame::new(w, h, data.clone());
        let mut e = MediaPipeHands::load(&dir).expect("load");
        let t = std::time::Instant::now();
        let palms = e.palm.detect(&frame, 0.5, 2);
        let palm_ms = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!("palms ({palm_ms:.1} ms): {palms:?}");
        assert_eq!(palms.len(), 1, "one palm");
        let t = std::time::Instant::now();
        let r = e.marker.run(&frame, hand_roi(&palms[0])).expect("landmarks");
        let lm_ms = t.elapsed().as_secs_f64() * 1000.0;
        eprintln!("landmarks ({lm_ms:.1} ms): score {} right {} pts {:?}", r.score, r.right, r.points);
        assert!(r.score > 0.8, "hand present: {}", r.score);
        assert!(r.right < 0.3, "a left hand: {}", r.right);
        // Fingers point up: tips above the wrist; thumb on the image left of the pinky.
        let p = &r.points;
        assert!(p[12].y < p[0].y - 100.0 && p[4].x < p[20].x, "{p:?}");
        // Mirrored, it reads as a right hand.
        let mut flipped = data;
        for row in flipped.chunks_exact_mut(w as usize * 4) {
            let px: Vec<[u8; 4]> = row.chunks_exact(4).rev().map(|c| [c[0], c[1], c[2], c[3]]).collect();
            for (d, s) in row.chunks_exact_mut(4).zip(px) {
                d.copy_from_slice(&s);
            }
        }
        let mirror = Frame::new(w, h, flipped);
        let found = e.detect(&mirror, &DetectOptions { max_hands: 2, sensitivity: 0.5 });
        assert_eq!(found.len(), 1);
        assert!(found[0].right > 0.7, "mirrored: a right hand: {}", found[0].right);
        // Steady-state cost of each stage.
        let roi = hand_roi(&palms[0]);
        let t = std::time::Instant::now();
        for _ in 0..5 {
            let _ = e.palm.detect(&frame, 0.5, 2);
        }
        let palm_ms = t.elapsed().as_secs_f64() * 200.0;
        let t = std::time::Instant::now();
        for _ in 0..5 {
            let _ = e.marker.run(&frame, roi);
        }
        eprintln!("steady: palm {palm_ms:.1} ms, landmarks {:.1} ms", t.elapsed().as_secs_f64() * 200.0);
    }
}
