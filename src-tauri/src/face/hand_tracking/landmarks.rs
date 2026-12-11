//! Hand landmarks: MediaPipe's hand landmark model returns 21 3D points, a presence score and
//! the handedness for a hand crop, and the points give the crop for the next frame.
//!
//! Point order (MediaPipe): 0 wrist; thumb 1 CMC, 2 MCP, 3 IP, 4 tip; index 5 MCP, 6 PIP,
//! 7 DIP, 8 tip; middle 9–12; ring 13–16; pinky 17–20. Points are frame pixels; z is in the
//! same pixel scale, relative to the wrist, positive away from the camera.

use super::HAND_POINTS;
use crate::face::detection::{load_plan, plain, sample_square, sigmoid, Plan, Roi};
use crate::face::{Vec2, Vec3};
use crate::frame::Frame;
use std::path::Path;
use tract_onnx::prelude::*;

pub const LANDMARK_FILE: &str = "hand_landmark_detector.onnx";
const LANDMARK_SIZE: usize = 256;

pub const WRIST: usize = 0;
pub const THUMB: [usize; 4] = [1, 2, 3, 4];
pub const INDEX: [usize; 4] = [5, 6, 7, 8];
pub const MIDDLE: [usize; 4] = [9, 10, 11, 12];
pub const RING: [usize; 4] = [13, 14, 15, 16];
pub const PINKY: [usize; 4] = [17, 18, 19, 20];
/// Index, middle, ring, pinky: MCP, PIP, DIP, tip.
pub const FINGERS: [[usize; 4]; 4] = [INDEX, MIDDLE, RING, PINKY];
/// Palm points MediaPipe uses to place the next crop (wrist, thumb base, knuckles).
const ROI_POINTS: [usize; 12] = [0, 1, 2, 3, 5, 6, 9, 10, 13, 14, 17, 18];

/// One landmark pass.
#[derive(Debug, Clone, PartialEq)]
pub struct LandmarkResult {
    /// Hand presence (0..1).
    pub score: f32,
    /// Probability that this is the subject's right hand (0..1).
    pub right: f32,
    pub points: [Vec3; HAND_POINTS],
}

pub struct HandLandmarker {
    plan: Plan,
    input: Vec<f32>,
}

/// A model output that is either a probability or a logit.
fn prob(v: f32) -> f32 {
    if (0.0..=1.0).contains(&v) {
        v
    } else {
        sigmoid(v)
    }
}

impl HandLandmarker {
    pub fn load(path: &Path) -> TractResult<Self> {
        Ok(Self { plan: load_plan(path, LANDMARK_SIZE)?, input: Vec::new() })
    }

    /// Landmarks for the hand in `roi`, in frame pixels.
    pub fn run(&mut self, frame: &Frame, roi: Roi) -> Option<LandmarkResult> {
        let mut buf = std::mem::take(&mut self.input);
        let r = self.run_with(frame, roi, &mut buf);
        self.input = buf;
        r
    }

    /// [`run`](Self::run) with the caller's input buffer, so two hands can run at once on
    /// different threads.
    pub fn run_with(&self, frame: &Frame, roi: Roi, scratch: &mut Vec<f32>) -> Option<LandmarkResult> {
        sample_square(frame, roi, LANDMARK_SIZE, scratch);
        let input = Tensor::from_shape(&[1, 3, LANDMARK_SIZE, LANDMARK_SIZE], scratch).ok()?;
        let out = match self.plan.run(tvec!(input.into())) {
            Ok(o) => o,
            Err(e) => {
                log::warn!("hand landmarks failed: {e}");
                return None;
            }
        };
        // Outputs, in order: presence score, handedness, landmarks (21×3).
        let mut scalars = Vec::new();
        let mut raw = None;
        for o in out.iter() {
            let data = plain(o).ok()?;
            if data.len() == HAND_POINTS * 3 {
                raw = Some(data);
            } else if let Some(&v) = data.first() {
                scalars.push(v);
            }
        }
        let raw = raw?;
        let (score, handed) = (prob(*scalars.first()?), prob(*scalars.get(1)?));
        // Normalized crop coordinates (pixel coordinates if an export left them unscaled).
        let scale = if raw.iter().step_by(3).any(|&x| x > 2.0) { 1.0 / LANDMARK_SIZE as f32 } else { 1.0 };
        let (s, c) = roi.angle.sin_cos();
        let points = std::array::from_fn(|i| {
            let p = &raw[i * 3..i * 3 + 3];
            let (nx, ny) = ((p[0] * scale - 0.5) * roi.side, (p[1] * scale - 0.5) * roi.side);
            Vec3::new(roi.center.x + nx * c - ny * s, roi.center.y + nx * s + ny * c, p[2] * scale * roi.side)
        });
        // This export's handedness reads the picture as is (checked on a photo of a left hand
        // and its mirror image), so on these unmirrored frames it is the subject's own side.
        Some(LandmarkResult { score, right: handed, points })
    }
}

/// The crop for the next frame (MediaPipe's landmarks → hand rect): turned so the fingers
/// point up, around the palm and finger bases, twice their extent, nudged toward the fingers.
pub fn roi_from_landmarks(pts: &[Vec3; HAND_POINTS]) -> Roi {
    let p = |i: usize| pts[i].xy();
    let wrist = p(WRIST);
    let knuckles = p(INDEX[0]).mid(p(RING[0])).mid(p(MIDDLE[0]));
    let up = (knuckles - wrist).norm();
    let angle = up.x.atan2(-up.y);
    let (u, v) = (Vec2::new(angle.cos(), angle.sin()), up * -1.0);
    let (mut lo, mut hi) = (Vec2::new(f32::MAX, f32::MAX), Vec2::new(f32::MIN, f32::MIN));
    for &i in &ROI_POINTS {
        let d = p(i) - wrist;
        let (a, b) = (d.x * u.x + d.y * u.y, d.x * v.x + d.y * v.y);
        lo = Vec2::new(lo.x.min(a), lo.y.min(b));
        hi = Vec2::new(hi.x.max(a), hi.y.max(b));
    }
    let mid = lo.mid(hi);
    let (bw, bh) = (hi.x - lo.x, hi.y - lo.y);
    let center = wrist + u * mid.x + v * mid.y + up * (0.1 * bh);
    Roi { center, side: bw.max(bh) * 2.0, angle }
}

/// Palm length (wrist to middle knuckle) in pixels, including depth.
pub fn palm_length(pts: &[Vec3; HAND_POINTS]) -> f32 {
    (pts[MIDDLE[0]] - pts[WRIST]).len()
}

/// Rejects broken results: non-finite points, or a palm too small or too big for the frame.
pub fn plausible(pts: &[Vec3; HAND_POINTS], w: u32, h: u32) -> bool {
    if !pts.iter().all(|p| p.x.is_finite() && p.y.is_finite() && p.z.is_finite()) {
        return false;
    }
    let palm = (pts[MIDDLE[0]].xy() - pts[WRIST].xy()).len().max((pts[INDEX[0]].xy() - pts[PINKY[0]].xy()).len());
    palm > 4.0 && palm < 1.5 * w.max(h) as f32
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// A flat right hand, palm toward the camera, fingers up, wrist at `wrist`, palm length
    /// `size` pixels; `curl` (0..1) bends the four fingers toward the camera.
    pub fn synthetic_hand(wrist: Vec2, size: f32, curl: f32) -> [Vec3; HAND_POINTS] {
        let mut pts = [Vec3::default(); HAND_POINTS];
        let s = size;
        let at = |x: f32, y: f32, z: f32| Vec3::new(wrist.x + x * s, wrist.y + y * s, z * s);
        pts[WRIST] = at(0.0, 0.0, 0.0);
        // Right hand facing the camera: the thumb is on the image right.
        let bases = [(0.3, -0.95), (0.08, -1.0), (-0.12, -0.95), (-0.3, -0.85)];
        let lens = [[0.45, 0.27, 0.22], [0.5, 0.3, 0.22], [0.46, 0.28, 0.21], [0.36, 0.2, 0.18]];
        for (f, idx) in FINGERS.iter().enumerate() {
            let (bx, by) = bases[f];
            pts[idx[0]] = at(bx, by, 0.0);
            let mut pos = (bx, by, 0.0f32);
            let mut ang = 0.0f32;
            for k in 0..3 {
                ang += curl * [1.2, 1.4, 0.9][k];
                // Bending toward the camera: up (−y) turns into −z.
                pos = (pos.0, pos.1 - lens[f][k] * ang.cos(), pos.2 - lens[f][k] * ang.sin());
                pts[idx[k + 1]] = at(pos.0, pos.1, pos.2);
            }
        }
        pts[THUMB[0]] = at(0.25, -0.2, -0.05);
        pts[THUMB[1]] = at(0.5, -0.45, -0.1);
        pts[THUMB[2]] = at(0.68, -0.65, -0.12);
        pts[THUMB[3]] = at(0.82, -0.82, -0.12);
        pts
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::synthetic_hand;
    use super::*;

    #[test]
    fn crop_follows_the_hand() {
        let pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 0.0);
        let r = roi_from_landmarks(&pts);
        assert!(r.angle.abs() < 0.15, "fingers up: {r:?}");
        // Centered over the palm, a little toward the fingers, about two hands wide.
        assert!(r.center.y < 260.0 && r.center.y > 180.0 && (r.center.x - 200.0).abs() < 40.0, "{r:?}");
        assert!(r.side > 180.0 && r.side < 320.0, "{r:?}");
        // Pointing right: the crop turns with the hand.
        let turned: [Vec3; HAND_POINTS] = pts.map(|p| {
            let d = Vec2::new(p.x - 200.0, p.y - 300.0).rotate(std::f32::consts::FRAC_PI_2);
            Vec3::new(200.0 + d.x, 300.0 + d.y, p.z)
        });
        let t = roi_from_landmarks(&turned);
        assert!((t.angle - std::f32::consts::FRAC_PI_2).abs() < 0.15, "{t:?}");
        assert!((t.side - r.side).abs() < 1.0);
    }

    #[test]
    fn implausible_hands_are_rejected() {
        let pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 0.0);
        assert!(plausible(&pts, 640, 480));
        assert!(!plausible(&synthetic_hand(Vec2::new(200.0, 300.0), 1.0, 0.0), 640, 480));
        let mut bad = pts;
        bad[3].x = f32::NAN;
        assert!(!plausible(&bad, 640, 480));
        assert!((palm_length(&pts) - 100.0).abs() < 1.0);
    }
}
