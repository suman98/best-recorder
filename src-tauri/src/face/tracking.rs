//! Face tracking over time: runs a landmark engine per frame, smooths the landmarks and the
//! head pose with One Euro filters (low jitter when still, low lag when moving), derives
//! the expression, and carries the last good result through short dropouts.

use super::detection::{create_engine, FaceRegions, HeadAngles, LandmarkEngine};
use super::expression::{Expression, ExpressionAnalyzer};
use super::{TrackingEngine, Vec2};
use crate::frame::Frame;
use std::time::Instant;

/// One Euro filter (Casiez et al. 2012): an adaptive low-pass whose cutoff rises with speed.
#[derive(Debug, Clone)]
pub struct OneEuro {
    pub min_cutoff: f32,
    pub beta: f32,
    d_cutoff: f32,
    prev: Option<(f32, f32)>,
}

impl OneEuro {
    pub fn new(min_cutoff: f32, beta: f32) -> Self {
        Self { min_cutoff, beta, d_cutoff: 1.0, prev: None }
    }

    fn alpha(cutoff: f32, dt: f32) -> f32 {
        let tau = 1.0 / (std::f32::consts::TAU * cutoff.max(1e-3));
        1.0 / (1.0 + tau / dt.max(1e-4))
    }

    pub fn filter(&mut self, x: f32, dt: f32) -> f32 {
        if !x.is_finite() {
            return self.prev.map(|p| p.0).unwrap_or(0.0);
        }
        match self.prev {
            None => {
                self.prev = Some((x, 0.0));
                x
            }
            Some((px, pdx)) => {
                let dx = (x - px) / dt.max(1e-4);
                let edx = pdx + Self::alpha(self.d_cutoff, dt) * (dx - pdx);
                let cutoff = self.min_cutoff + self.beta * edx.abs();
                let ex = px + Self::alpha(cutoff, dt) * (x - px);
                self.prev = Some((ex, edx));
                ex
            }
        }
    }

    pub fn reset(&mut self) {
        self.prev = None;
    }
}

/// Where the head is and how it is turned.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HeadPose {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    /// Face center in frame pixels.
    pub center: Vec2,
    /// Forehead-to-chin distance in pixels.
    pub size: f32,
}

#[derive(Debug, Clone)]
pub struct TrackedFace {
    pub regions: FaceRegions,
    pub pose: HeadPose,
    pub expression: Expression,
    pub score: f32,
    /// Seconds since the face was last seen (0 = this frame).
    pub lost_for: f32,
}

/// Head angles from 2D landmarks (engines without a 3D mesh). `nose_ratio0` is where the
/// nose tip sits between the eye line and the mouth on a level face.
pub fn estimate_angles_2d(r: &FaceRegions, nose_ratio0: f32) -> HeadAngles {
    let roll = r.roll();
    let origin = r.eye_center_a().mid(r.eye_center_b());
    let tf = |p: Vec2| (p - origin).rotate(-roll);
    let nose = tf(r.nose_tip);
    // Horizontal: nose position between the face's left and right edges at nose height.
    let oval: Vec<Vec2> = r.oval.iter().map(|p| tf(*p)).collect();
    let near: Vec<&Vec2> = oval.iter().filter(|p| (p.y - nose.y).abs() < r.eye_distance() * 0.6).collect();
    let (l, rr) = if near.len() >= 2 {
        (near.iter().map(|p| p.x).fold(f32::MAX, f32::min), near.iter().map(|p| p.x).fold(f32::MIN, f32::max))
    } else {
        (-r.eye_distance(), r.eye_distance())
    };
    let ratio = ((nose.x - l) - (rr - nose.x)) / (rr - l).max(1.0);
    let yaw = (ratio * 1.25).clamp(-1.0, 1.0).asin();
    // Vertical: nose tip between the eye line (y = 0) and the mouth.
    let mouth = super::centroid(&r.lips_outer.iter().map(|p| tf(*p)).collect::<Vec<_>>());
    let t = nose.y / mouth.y.max(1.0);
    let pitch = ((t - nose_ratio0) * 2.6).clamp(-0.9, 0.9);
    HeadAngles { yaw, pitch, roll }
}

/// Neutral-pose offsets, captured by "Calibrate".
#[derive(Debug, Clone, Copy)]
struct PoseZero {
    yaw: f32,
    pitch: f32,
    nose_ratio: f32,
    calibrated: bool,
}

/// A FaceMesh pitch reads ~0.1 rad nose-down on a level face (the forehead landmark sits
/// back on the skull); this is the default correction until the user calibrates.
const DEFAULT_MESH_PITCH: f32 = 0.1;

/// Frames averaged for a calibration.
const CALIBRATION_FRAMES: usize = 10;

pub struct FaceTracker {
    engine: Box<dyn LandmarkEngine>,
    pub kind: TrackingEngine,
    point_filters: Vec<(OneEuro, OneEuro)>,
    shape_key: [usize; 7],
    /// Each smoothed pupil's offset from its eye center, held while a pupil is not found.
    pupil_offset: [Vec2; 2],
    pose_filters: [OneEuro; 6],
    expr: ExpressionAnalyzer,
    zero: PoseZero,
    /// Calibration in progress: raw (yaw, pitch) samples collected so far.
    zero_samples: Option<Vec<(f32, f32)>>,
    last: Option<TrackedFace>,
    last_time: Option<Instant>,
    /// Milliseconds the engine took on the latest frame.
    pub engine_ms: f32,
}

impl FaceTracker {
    pub fn new(kind: TrackingEngine) -> Result<Self, String> {
        Ok(Self::with_engine(create_engine(kind)?, kind))
    }

    pub fn with_engine(engine: Box<dyn LandmarkEngine>, kind: TrackingEngine) -> Self {
        Self {
            engine,
            kind,
            point_filters: Vec::new(),
            shape_key: [0; 7],
            pupil_offset: [Vec2::default(); 2],
            pose_filters: std::array::from_fn(|_| OneEuro::new(1.5, 0.5)),
            expr: ExpressionAnalyzer::new(),
            zero: PoseZero { yaw: 0.0, pitch: 0.0, nose_ratio: 0.55, calibrated: false },
            zero_samples: None,
            last: None,
            last_time: None,
            engine_ms: 0.0,
        }
    }

    pub fn engine_name(&self) -> &'static str {
        self.engine.name()
    }

    /// Treat the current pose and face as neutral.
    pub fn calibrate(&mut self) {
        self.zero_samples = Some(Vec::new());
        self.expr.calibrate();
    }

    pub fn reset(&mut self) {
        self.engine.reset();
        self.last = None;
        self.last_time = None;
        self.point_filters.clear();
        for f in &mut self.pose_filters {
            f.reset();
        }
    }

    /// Whether a calibration has been accepted.
    pub fn is_calibrated(&self) -> bool {
        self.zero.calibrated
    }

    fn tune(&mut self, smoothing: f32) {
        let s = smoothing.clamp(0.0, 1.0);
        // Points are in pixels: beta per px/s. Angles in radians: beta per rad/s.
        let (pt_cut, ang_cut) = (4.0 + (0.6 - 4.0) * s, 3.0 + (0.5 - 3.0) * s);
        // Lips move fast and in small steps (speech): a high cutoff keeps the avatar's mouth
        // in time with the voice. Eye contours get a little more than the rest: a blink
        // is fast enough to open the filter by itself (beta), while an open eye stays
        // still instead of twitching with the landmark noise. Pupils are the noisiest
        // points and only move in glances, so they get the steadiest filter.
        let lip_cut = (pt_cut * 2.5).clamp(5.0, 10.0);
        let eye_cut = (pt_cut * 1.3).clamp(1.5, 5.0);
        let pupil_cut = (pt_cut * 0.7).clamp(0.8, 3.0);
        let k = self.shape_key;
        let eyes = k[0]..k[0] + k[1] + k[2];
        let lips_from = k[0] + k[1] + k[2] + k[3] + k[4];
        let lips = lips_from..lips_from + k[5] + k[6];
        let n = self.point_filters.len();
        for (i, (fx, fy)) in self.point_filters.iter_mut().enumerate() {
            let (cut, beta) = if lips.contains(&i) {
                (lip_cut, 0.08)
            } else if eyes.contains(&i) {
                (eye_cut, 0.06)
            } else if i + 2 >= n {
                (pupil_cut, 0.04)
            } else {
                (pt_cut, 0.03)
            };
            fx.min_cutoff = cut;
            fy.min_cutoff = cut;
            fx.beta = beta;
            fy.beta = beta;
        }
        for (i, f) in self.pose_filters.iter_mut().enumerate() {
            if i < 3 {
                f.min_cutoff = ang_cut;
                f.beta = 0.6;
            } else {
                f.min_cutoff = pt_cut;
                f.beta = 0.03;
            }
        }
    }

    /// Track one frame. Returns the latest known face (with `lost_for > 0` while the face is
    /// missing), or `None` before a face was ever seen.
    pub fn update(&mut self, frame: &Frame, now: Instant, smoothing: f32) -> Option<TrackedFace> {
        let dt = self.last_time.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(1.0 / 30.0).clamp(1.0 / 240.0, 0.25);
        self.last_time = Some(now);
        let t0 = Instant::now();
        let obs = self.engine.detect(frame);
        self.engine_ms = t0.elapsed().as_secs_f32() * 1000.0;

        let Some(obs) = obs else {
            let last = self.last.as_mut()?;
            last.lost_for += dt;
            if last.lost_for > 0.4 {
                // Re-seed the filters when the face comes back somewhere else.
                self.point_filters.clear();
                for f in &mut self.pose_filters {
                    f.reset();
                }
            }
            return Some(last.clone());
        };

        // Smooth every landmark.
        let mut regions = obs.regions;
        if regions.shape_key() != self.shape_key {
            self.shape_key = regions.shape_key();
            self.point_filters.clear();
        }
        let mut pts = regions.points();
        if self.point_filters.len() != pts.len() {
            self.point_filters = pts.iter().map(|_| (OneEuro::new(2.0, 0.03), OneEuro::new(2.0, 0.03))).collect();
        }
        // A pupil not found this frame (closed eye, glare) is held where it last sat in its
        // eye; feeding the placeholder would drag the smoothed pupil toward the frame corner
        // and make the eyes jump when it comes back.
        let n = pts.len();
        let eyes = [regions.eye_center_a(), regions.eye_center_b()];
        for (k, found) in [regions.pupil_a.is_some(), regions.pupil_b.is_some()].into_iter().enumerate() {
            if !found {
                pts[n - 2 + k] = eyes[k] + self.pupil_offset[k];
            }
        }
        self.tune(smoothing);
        let smooth: Vec<Vec2> = pts.iter().zip(self.point_filters.iter_mut()).map(|(p, (fx, fy))| Vec2::new(fx.filter(p.x, dt), fy.filter(p.y, dt))).collect();
        regions.set_points(&smooth);
        for (k, p) in [regions.pupil_a, regions.pupil_b].into_iter().enumerate() {
            let eye = if k == 0 { regions.eye_center_a() } else { regions.eye_center_b() };
            if let Some(p) = p {
                self.pupil_offset[k] = p - eye;
            }
        }

        let (raw, mesh) = match obs.angles {
            Some(a) => (a, true),
            None => (estimate_angles_2d(&regions, self.zero.nose_ratio), false),
        };
        // Calibration averages a few frames and ignores poses that cannot be a neutral,
        // camera-facing head (a face half out of frame gives wild angles).
        if let Some(samples) = self.zero_samples.as_mut() {
            samples.push((raw.yaw, raw.pitch));
            if samples.len() >= CALIBRATION_FRAMES {
                let n = samples.len() as f32;
                let yaw = samples.iter().map(|s| s.0).sum::<f32>() / n;
                let pitch = samples.iter().map(|s| s.1).sum::<f32>() / n;
                self.zero_samples = None;
                if yaw.abs() > 0.6 || pitch.abs() > 0.7 {
                    log::warn!("face: calibration ignored, head not facing the camera (yaw {yaw:.2}, pitch {pitch:.2})");
                } else {
                    self.zero.yaw = yaw;
                    if mesh {
                        self.zero.pitch = pitch;
                    } else {
                        // Move the level-face nose ratio so the 2D pitch reads zero now.
                        self.zero.nose_ratio += pitch / 2.6;
                        self.zero.pitch = 0.0;
                    }
                    self.zero.calibrated = true;
                    log::info!("face: calibrated neutral pose (yaw {yaw:.2}, pitch {pitch:.2})");
                }
            }
        }
        let default_pitch = if mesh && !self.zero.calibrated { DEFAULT_MESH_PITCH } else { 0.0 };
        let center = regions.center();
        let size = regions.face_height();
        let f = &mut self.pose_filters;
        let pose = HeadPose {
            yaw: f[0].filter(raw.yaw - self.zero.yaw, dt),
            pitch: f[1].filter(raw.pitch - self.zero.pitch - default_pitch, dt),
            roll: f[2].filter(raw.roll, dt),
            center: Vec2::new(f[3].filter(center.x, dt), f[4].filter(center.y, dt)),
            size: f[5].filter(size, dt),
        };
        let expression = self.expr.update(&regions, pose.yaw, pose.pitch, dt);
        let face = TrackedFace { regions, pose, expression, score: obs.score, lost_for: 0.0 };
        self.last = Some(face.clone());
        Some(face)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::detection::FaceObservation;

    #[test]
    fn one_euro_smooths_noise_but_follows_moves() {
        let mut f = OneEuro::new(1.0, 0.05);
        let mut out = 0.0;
        // Jitter around 100.
        for i in 0..60 {
            out = f.filter(100.0 + if i % 2 == 0 { 2.0 } else { -2.0 }, 1.0 / 30.0);
        }
        assert!((out - 100.0).abs() < 1.0, "jitter suppressed: {out}");
        // A fast move is followed within a few frames.
        for _ in 0..6 {
            out = f.filter(300.0, 1.0 / 30.0);
        }
        assert!(out > 260.0, "fast move followed: {out}");
    }

    /// Engine that replays a fixed face, or nothing.
    struct Fake(Option<FaceObservation>);
    impl LandmarkEngine for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn detect(&mut self, _f: &Frame) -> Option<FaceObservation> {
            self.0.clone()
        }
        fn reset(&mut self) {}
    }

    fn face() -> FaceObservation {
        let regions = crate::face::expression::tests_support::synthetic_face();
        FaceObservation { score: 0.99, regions, angles: None }
    }

    #[test]
    fn tracker_holds_through_dropouts() {
        let frame = Frame::new(64, 64, vec![0; 64 * 64 * 4]);
        let mut t = FaceTracker::with_engine(Box::new(Fake(Some(face()))), TrackingEngine::Auto);
        let t0 = Instant::now();
        let mut last = None;
        for i in 0..10 {
            last = t.update(&frame, t0 + std::time::Duration::from_millis(33 * i), 0.5);
        }
        let seen = last.expect("face");
        assert_eq!(seen.lost_for, 0.0);
        assert!(seen.pose.yaw.abs() < 0.1 && seen.pose.pitch.abs() < 0.2, "{:?}", seen.pose);
        // Engine loses the face: the tracker keeps the last face and counts the time.
        t.engine = Box::new(Fake(None));
        let held = t.update(&frame, t0 + std::time::Duration::from_millis(400), 0.5).expect("held");
        assert!(held.lost_for > 0.0);
        assert_eq!(held.pose.center, seen.pose.center);
    }

    /// Engine that plays a list of faces, one per frame (the last one repeats).
    struct Script(Vec<FaceRegions>, usize);
    impl LandmarkEngine for Script {
        fn name(&self) -> &'static str {
            "script"
        }
        fn detect(&mut self, _f: &Frame) -> Option<FaceObservation> {
            let r = self.0[self.1.min(self.0.len() - 1)].clone();
            self.1 += 1;
            Some(FaceObservation { score: 0.99, regions: r, angles: None })
        }
        fn reset(&mut self) {}
    }

    fn run(faces: Vec<FaceRegions>) -> Vec<Expression> {
        let frame = Frame::new(64, 64, vec![0; 64 * 64 * 4]);
        let n = faces.len();
        let mut t = FaceTracker::with_engine(Box::new(Script(faces, 0)), TrackingEngine::Auto);
        let t0 = Instant::now();
        (0..n).filter_map(|i| t.update(&frame, t0 + std::time::Duration::from_millis(33 * i as u64), 0.5)).map(|f| f.expression).collect()
    }

    fn with_pupils(mut r: FaceRegions, dx: f32) -> FaceRegions {
        r.pupil_a = Some(r.eye_center_a() + Vec2::new(dx, 0.0));
        r.pupil_b = Some(r.eye_center_b() + Vec2::new(dx, 0.0));
        r
    }

    #[test]
    fn quick_blinks_get_through_and_open_eyes_stay_open() {
        use crate::face::expression::tests::synthetic;
        let eye = |open: f32| synthetic(open, 0.0, 90.0, 0.0, 30.0, 0.0);
        // Open, then a 130 ms blink (half, closed x3, half), then open again.
        let mut faces: Vec<FaceRegions> = (0..40).map(|_| eye(0.35)).collect();
        faces.extend([eye(0.15), eye(0.03), eye(0.03), eye(0.03), eye(0.15)]);
        faces.extend((0..15).map(|_| eye(0.35)));
        let e = run(faces);
        let peak = e[40..46].iter().map(|e| e.blink_a.min(e.blink_b)).fold(0.0, f32::max);
        assert!(peak > 0.85, "the blink closes the eyes: {peak}");
        assert!(e[30..40].iter().all(|e| e.blink_a < 0.02 && e.blink_b < 0.02), "open eyes are fully open");
        assert!(e[52..].iter().all(|e| e.blink_a < 0.15), "and open again soon after");
    }

    #[test]
    fn a_lost_pupil_does_not_move_the_gaze() {
        let base = crate::face::expression::tests_support::synthetic_face();
        let mut faces: Vec<FaceRegions> = (0..40).map(|_| with_pupils(base.clone(), 0.0)).collect();
        // One pupil is not found for a few frames (glare), then both are back.
        for _ in 0..4 {
            let mut f = with_pupils(base.clone(), 0.0);
            f.pupil_a = None;
            faces.push(f);
        }
        faces.extend((0..10).map(|_| with_pupils(base.clone(), 0.0)));
        let e = run(faces);
        let worst = e[38..].iter().map(|e| e.gaze_x.abs().max(e.gaze_y.abs())).fold(0.0, f32::max);
        assert!(worst < 0.03, "gaze holds still: {worst}");
        // A real look to the side still shows.
        let mut faces: Vec<FaceRegions> = (0..40).map(|_| with_pupils(base.clone(), 0.0)).collect();
        faces.extend((0..20).map(|_| with_pupils(base.clone(), 9.0)));
        let e = run(faces);
        assert!(e.last().unwrap().gaze_x > 0.4, "glance followed: {:?}", e.last().unwrap());
    }

    #[test]
    fn two_d_angles_follow_the_nose() {
        let mut r = crate::face::expression::tests_support::synthetic_face();
        let level = estimate_angles_2d(&r, 0.55);
        assert!(level.yaw.abs() < 0.05, "{level:?}");
        r.nose_tip.x += 40.0;
        let turned = estimate_angles_2d(&r, 0.55);
        assert!(turned.yaw > 0.3, "nose right = positive yaw: {turned:?}");
        r.nose_tip.x -= 40.0;
        r.nose_tip.y += 25.0;
        assert!(estimate_angles_2d(&r, 0.55).pitch > 0.2, "nose lower = looking down");
    }
}
