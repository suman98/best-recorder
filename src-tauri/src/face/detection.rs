//! Face detection and landmarks.
//!
//! Two engines produce the same engine-neutral [`FaceObservation`]:
//!
//! * **MediaPipe** (every platform): BlazeFace finds a face in a 256×256 letterbox of the
//!   frame, then FaceMesh returns 468 3D landmarks from a 192×192 crop aligned with the eyes.
//!   As in MediaPipe's own graph, the detector only runs to (re)acquire a face: afterwards
//!   each frame's landmarks give the crop for the next frame, which keeps tracking at one
//!   ~10 ms network run per frame. Inference is pure Rust (tract), so nothing is downloaded
//!   or linked at runtime; the models (Apache-2.0) ship in `resources/face`.
//! * **Apple Vision** (macOS): `VNDetectFaceLandmarksRequest` runs on the Neural Engine / GPU
//!   and needs no model files. It reports 76 points and head angles.
//!
//! All coordinates are frame pixels. "a" is the feature on the image's left, "b" the one on
//! its right (camera frames are not mirrored here; mirroring happens in the compositor).

use super::{bounds, centroid, Vec2, Vec3};
use crate::frame::Frame;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Engine-neutral face geometry in frame pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FaceRegions {
    /// Closed outline of the face (forehead, temples, jaw, chin).
    pub oval: Vec<Vec2>,
    /// Closed eye contours.
    pub eye_a: Vec<Vec2>,
    pub eye_b: Vec<Vec2>,
    pub pupil_a: Option<Vec2>,
    pub pupil_b: Option<Vec2>,
    /// Brow center lines, outer end first.
    pub brow_a: Vec<Vec2>,
    pub brow_b: Vec<Vec2>,
    /// Closed lip contours.
    pub lips_outer: Vec<Vec2>,
    pub lips_inner: Vec<Vec2>,
    pub nose_tip: Vec2,
    /// Between the eyes.
    pub nose_bridge: Vec2,
    pub forehead: Vec2,
    pub chin: Vec2,
}

impl FaceRegions {
    /// Every point, in a fixed order (used for smoothing).
    pub fn points(&self) -> Vec<Vec2> {
        let mut v = Vec::with_capacity(160);
        for r in [&self.oval, &self.eye_a, &self.eye_b, &self.brow_a, &self.brow_b, &self.lips_outer, &self.lips_inner] {
            v.extend_from_slice(r);
        }
        v.extend([self.nose_tip, self.nose_bridge, self.forehead, self.chin]);
        v.push(self.pupil_a.unwrap_or_default());
        v.push(self.pupil_b.unwrap_or_default());
        v
    }

    /// Inverse of [`points`](Self::points) for a set of the same shape.
    pub fn set_points(&mut self, pts: &[Vec2]) {
        let mut i = 0;
        for r in [&mut self.oval, &mut self.eye_a, &mut self.eye_b, &mut self.brow_a, &mut self.brow_b, &mut self.lips_outer, &mut self.lips_inner] {
            for p in r.iter_mut() {
                *p = pts[i];
                i += 1;
            }
        }
        self.nose_tip = pts[i];
        self.nose_bridge = pts[i + 1];
        self.forehead = pts[i + 2];
        self.chin = pts[i + 3];
        if self.pupil_a.is_some() {
            self.pupil_a = Some(pts[i + 4]);
        }
        if self.pupil_b.is_some() {
            self.pupil_b = Some(pts[i + 5]);
        }
    }

    pub fn shape_key(&self) -> [usize; 7] {
        [self.oval.len(), self.eye_a.len(), self.eye_b.len(), self.brow_a.len(), self.brow_b.len(), self.lips_outer.len(), self.lips_inner.len()]
    }

    pub fn eye_center_a(&self) -> Vec2 {
        centroid(&self.eye_a)
    }
    pub fn eye_center_b(&self) -> Vec2 {
        centroid(&self.eye_b)
    }
    /// Distance between the eye centers (the face's natural unit).
    pub fn eye_distance(&self) -> f32 {
        self.eye_center_a().dist(self.eye_center_b()).max(1.0)
    }
    /// Head roll from the eye line (radians, clockwise positive in y-down frames).
    pub fn roll(&self) -> f32 {
        let d = self.eye_center_b() - self.eye_center_a();
        d.y.atan2(d.x)
    }
    pub fn center(&self) -> Vec2 {
        bounds(&self.oval).map(|(lo, hi)| lo.mid(hi)).unwrap_or(self.nose_tip)
    }
    /// Forehead-to-chin distance.
    pub fn face_height(&self) -> f32 {
        self.forehead.dist(self.chin).max(1.0)
    }

    /// Mirror-free sanity checks: enough points and a plausible size.
    pub fn is_plausible(&self, w: u32, h: u32) -> bool {
        let fh = self.face_height();
        self.eye_a.len() >= 4 && self.eye_b.len() >= 4 && self.lips_outer.len() >= 4 && fh > 12.0 && fh < 2.0 * w.max(h) as f32
    }
}

/// Head orientation in radians: yaw > 0 turns the nose toward the image's right, pitch > 0
/// tilts it down, roll > 0 is clockwise.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HeadAngles {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FaceObservation {
    pub score: f32,
    pub regions: FaceRegions,
    /// Angles measured by the engine (3D mesh or Vision); `None` means estimate from 2D.
    pub angles: Option<HeadAngles>,
}

pub trait LandmarkEngine: Send {
    fn name(&self) -> &'static str;
    fn detect(&mut self, frame: &Frame) -> Option<FaceObservation>;
    /// Forget the tracked face (camera switched, settings changed).
    fn reset(&mut self);
}

// ------------------------------------------------------------------ model files

static RESOURCE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Called once at startup with the app's resource directory.
pub fn set_resource_dir(dir: PathBuf) {
    let _ = RESOURCE_DIR.set(dir);
}

pub const DETECTOR_FILE: &str = "face_detector.onnx";
pub const MESH_FILE: &str = "face_landmark_detector.onnx";

/// Directory holding the MediaPipe face models, if installed: `MERO_FACE_MODELS`, the
/// bundle's resources, or the source tree during development.
pub fn models_dir() -> Option<PathBuf> {
    find_models(&[DETECTOR_FILE, MESH_FILE])
}

/// The first model directory (same search order as [`models_dir`]) holding all `files`.
pub fn find_models(files: &[&str]) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("MERO_FACE_MODELS") {
        candidates.push(PathBuf::from(p));
    }
    if let Some(r) = RESOURCE_DIR.get() {
        candidates.push(r.join("resources").join("face"));
        candidates.push(r.join("face"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            candidates.push(d.join("resources").join("face"));
            candidates.push(d.join("../Resources/resources/face"));
        }
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("resources").join("face"));
    candidates.into_iter().find(|d| files.iter().all(|f| d.join(f).is_file()))
}

pub fn vision_supported() -> bool {
    cfg!(target_os = "macos")
}

/// Create the engine for a setting; `Err` explains why none is available.
pub fn create_engine(kind: super::TrackingEngine) -> Result<Box<dyn LandmarkEngine>, String> {
    use super::TrackingEngine as K;
    let mediapipe = || -> Result<Box<dyn LandmarkEngine>, String> {
        let dir = models_dir().ok_or_else(|| "MediaPipe face models are not installed (run `node scripts/fetch-face-models.mjs`)".to_string())?;
        MediaPipeEngine::load(&dir).map(|e| Box::new(e) as Box<dyn LandmarkEngine>).map_err(|e| format!("MediaPipe models failed to load: {e}"))
    };
    let vision = || -> Result<Box<dyn LandmarkEngine>, String> {
        vision::VisionEngine::new().map(|e| Box::new(e) as Box<dyn LandmarkEngine>).ok_or_else(|| "Apple Vision face tracking is only available on macOS".to_string())
    };
    match kind {
        K::MediaPipe => mediapipe(),
        K::Vision => vision(),
        K::Auto => mediapipe().or_else(|e| {
            log::info!("face: {e}; trying Apple Vision");
            vision().map_err(|e2| format!("{e}. {e2}."))
        }),
    }
}

// ------------------------------------------------------------------ MediaPipe

use tract_onnx::prelude::*;

pub(crate) type Plan = std::sync::Arc<TypedRunnableModel>;

const DET_SIZE: usize = 256;
const MESH_SIZE: usize = 192;
const DET_THRESHOLD: f32 = 0.55;
const MESH_THRESHOLD: f32 = 0.5;

/// MediaPipe FaceMesh topology (468 points).
mod mesh {
    pub const OVAL: [usize; 36] = [
        10, 338, 297, 332, 284, 251, 389, 356, 454, 323, 361, 288, 397, 365, 379, 378, 400, 377, 152, 148, 176, 149, 150, 136, 172, 58, 132, 93, 234, 127, 162, 21,
        54, 103, 67, 109,
    ];
    /// Subject's right eye (image left): outer corner, upper lid, inner corner, lower lid.
    pub const EYE_R: [usize; 16] = [33, 246, 161, 160, 159, 158, 157, 173, 133, 155, 154, 153, 145, 144, 163, 7];
    pub const EYE_L: [usize; 16] = [263, 466, 388, 387, 386, 385, 384, 398, 362, 382, 381, 380, 374, 373, 390, 249];
    /// Brow upper / lower edges, outer end first.
    pub const BROW_R: ([usize; 5], [usize; 5]) = ([70, 63, 105, 66, 107], [46, 53, 52, 65, 55]);
    pub const BROW_L: ([usize; 5], [usize; 5]) = ([300, 293, 334, 296, 336], [276, 283, 282, 295, 285]);
    pub const LIPS_OUTER: [usize; 20] = [61, 185, 40, 39, 37, 0, 267, 269, 270, 409, 291, 375, 321, 405, 314, 17, 84, 181, 91, 146];
    pub const LIPS_INNER: [usize; 20] = [78, 191, 80, 81, 82, 13, 312, 311, 310, 415, 308, 324, 318, 402, 317, 14, 87, 178, 88, 95];
    pub const NOSE_TIP: usize = 1;
    pub const NOSE_BRIDGE: usize = 168;
    pub const FOREHEAD: usize = 10;
    pub const CHIN: usize = 152;
    pub const EYE_OUTER_R: usize = 33;
    pub const EYE_OUTER_L: usize = 263;
    pub const CHEEK_R: usize = 234;
    pub const CHEEK_L: usize = 454;
}

/// A square, rotated crop of the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Roi {
    pub center: Vec2,
    pub side: f32,
    pub angle: f32,
}

pub struct MediaPipeEngine {
    detector: Plan,
    mesh: Plan,
    anchors: Vec<(f32, f32)>,
    roi: Option<Roi>,
    input: Vec<f32>,
    /// Frames to skip before the next full detection while no face is found (the detector
    /// costs ~3× a landmark pass).
    cooldown: u32,
}

pub(crate) fn load_plan(path: &Path, size: usize) -> TractResult<Plan> {
    tract_onnx::onnx().model_for_path(path)?.with_input_fact(0, f32::fact([1, 3, size, size]).into())?.into_optimized()?.into_runnable()
}

/// BlazeFace (back / 256) SSD anchors: 16×16 cells × 2, then 8×8 cells × 6, unit size.
fn blazeface_anchors() -> Vec<(f32, f32)> {
    let mut a = Vec::with_capacity(896);
    for (grid, per) in [(16usize, 2usize), (8, 6)] {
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

pub(crate) fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x.clamp(-100.0, 100.0)).exp())
}

/// Bilinear sample of a rotated square of `frame` into planar RGB in [0, 1].
pub fn sample_square(frame: &Frame, roi: Roi, size: usize, out: &mut Vec<f32>) {
    out.clear();
    out.resize(3 * size * size, 0.0);
    let (w, h) = (frame.width as i32, frame.height as i32);
    let stride = frame.width as usize * 4;
    let (s, c) = roi.angle.sin_cos();
    let step = roi.side / size as f32;
    let (ux, uy) = (c * step, s * step);
    let (vx, vy) = (-s * step, c * step);
    let half = (size as f32 - 1.0) / 2.0;
    let plane = size * size;
    let data = &frame.data;
    for v in 0..size {
        let dv = v as f32 - half;
        let mut x = roi.center.x - half * ux + dv * vx;
        let mut y = roi.center.y - half * uy + dv * vy;
        for u in 0..size {
            let (xf, yf) = (x - 0.5, y - 0.5);
            let (xi, yi) = (xf.floor() as i32, yf.floor() as i32);
            if xi >= 0 && yi >= 0 && xi + 1 < w && yi + 1 < h {
                let (fx, fy) = (xf - xi as f32, yf - yi as f32);
                let p00 = yi as usize * stride + xi as usize * 4;
                let p01 = p00 + 4;
                let p10 = p00 + stride;
                let p11 = p10 + 4;
                let (w00, w01, w10, w11) = ((1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy);
                let i = v * size + u;
                for (ch, src) in [(0usize, 2usize), (1, 1), (2, 0)] {
                    let val = data[p00 + src] as f32 * w00 + data[p01 + src] as f32 * w01 + data[p10 + src] as f32 * w10 + data[p11 + src] as f32 * w11;
                    out[ch * plane + i] = val * (1.0 / 255.0);
                }
            }
            x += ux;
            y += uy;
        }
    }
}

pub(crate) fn plain(v: &TValue) -> TractResult<Vec<f32>> {
    let a = v.to_plain_array_view::<f32>()?;
    Ok(a.as_slice().map(|s| s.to_vec()).unwrap_or_else(|| a.iter().copied().collect()))
}

impl MediaPipeEngine {
    pub fn load(dir: &Path) -> TractResult<Self> {
        let t = std::time::Instant::now();
        let detector = load_plan(&dir.join(DETECTOR_FILE), DET_SIZE)?;
        let mesh = load_plan(&dir.join(MESH_FILE), MESH_SIZE)?;
        log::info!("face: MediaPipe models loaded from {} in {:.0} ms", dir.display(), t.elapsed().as_secs_f64() * 1000.0);
        Ok(Self { detector, mesh, anchors: blazeface_anchors(), roi: None, input: Vec::new(), cooldown: 0 })
    }

    /// Full-frame BlazeFace pass: the best face's crop region, if any.
    pub fn find_face(&mut self, frame: &Frame) -> Option<Roi> {
        let (w, h) = (frame.width as f32, frame.height as f32);
        let side = w.max(h);
        let letterbox = Roi { center: Vec2::new(w / 2.0, h / 2.0), side, angle: 0.0 };
        sample_square(frame, letterbox, DET_SIZE, &mut self.input);
        let input = Tensor::from_shape(&[1, 3, DET_SIZE, DET_SIZE], &self.input).ok()?;
        let out = match self.detector.run(tvec!(input.into())) {
            Ok(o) => o,
            Err(e) => {
                log::warn!("face detector failed: {e}");
                return None;
            }
        };
        // Outputs: coords (…×16) and scores (…×1) for the 512- and 384-anchor heads.
        let (mut coords, mut scores): (Vec<(usize, Vec<f32>)>, Vec<(usize, Vec<f32>)>) = (vec![], vec![]);
        for o in out.iter() {
            let shape = o.shape().to_vec();
            let n = *shape.get(1)?;
            let data = plain(o).ok()?;
            if shape.last() == Some(&16) {
                coords.push((n, data));
            } else {
                scores.push((n, data));
            }
        }
        coords.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        scores.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let mut best: Option<(f32, usize, usize)> = None;
        let mut base = 0usize;
        for (head, (n, s)) in scores.iter().enumerate() {
            for i in 0..*n {
                let p = sigmoid(s[i]);
                if p >= DET_THRESHOLD && best.is_none_or(|b| p > b.0) {
                    best = Some((p, head, i));
                }
            }
            base += n;
        }
        let _ = base;
        let (score, head, i) = best?;
        let offset: usize = coords[..head].iter().map(|(n, _)| *n).sum();
        let (ax, ay) = self.anchors[offset + i];
        let r = &coords[head].1[i * 16..i * 16 + 16];
        let s = DET_SIZE as f32;
        let to_frame = |nx: f32, ny: f32| Vec2::new(letterbox.center.x + (nx - 0.5) * side, letterbox.center.y + (ny - 0.5) * side);
        let center = to_frame(r[0] / s + ax, r[1] / s + ay);
        let (bw, bh) = (r[2] / s * side, r[3] / s * side);
        // Keypoints 0 and 1 are the subject's right and left eye.
        let eye_r = to_frame(r[4] / s + ax, r[5] / s + ay);
        let eye_l = to_frame(r[6] / s + ax, r[7] / s + ay);
        let angle = (eye_l.y - eye_r.y).atan2(eye_l.x - eye_r.x);
        log::debug!("face detected: score {score:.2} at {:.0},{:.0} size {:.0}", center.x, center.y, bw.max(bh));
        Some(Roi { center, side: bw.max(bh) * 1.5, angle })
    }

    /// FaceMesh on a crop: score and landmarks in frame pixels (z in pixels, toward the
    /// camera negative).
    pub fn landmarks(&mut self, frame: &Frame, roi: Roi) -> Option<(f32, Vec<Vec3>)> {
        sample_square(frame, roi, MESH_SIZE, &mut self.input);
        let input = Tensor::from_shape(&[1, 3, MESH_SIZE, MESH_SIZE], &self.input).ok()?;
        let out = match self.mesh.run(tvec!(input.into())) {
            Ok(o) => o,
            Err(e) => {
                log::warn!("face mesh failed: {e}");
                return None;
            }
        };
        let (mut score, mut pts) = (None, None);
        for o in out.iter() {
            let data = plain(o).ok()?;
            if data.len() == 468 * 3 {
                pts = Some(data);
            } else if let Some(&v) = data.first() {
                score = Some(if (0.0..=1.0).contains(&v) { v } else { sigmoid(v) });
            }
        }
        let (score, raw) = (score?, pts?);
        // Normalized crop coordinates (pixel coordinates if an export left them unscaled).
        let scale = if raw.iter().step_by(3).any(|&x| x > 2.0) { 1.0 / MESH_SIZE as f32 } else { 1.0 };
        let (s, c) = roi.angle.sin_cos();
        let pts = raw
            .chunks_exact(3)
            .map(|p| {
                let (nx, ny) = ((p[0] * scale - 0.5) * roi.side, (p[1] * scale - 0.5) * roi.side);
                Vec3::new(roi.center.x + nx * c - ny * s, roi.center.y + nx * s + ny * c, p[2] * scale * roi.side)
            })
            .collect();
        Some((score, pts))
    }

    /// The crop for the next frame, from this frame's landmarks.
    fn next_roi(pts: &[Vec3]) -> Roi {
        let (a, b) = (pts[mesh::EYE_OUTER_R].xy(), pts[mesh::EYE_OUTER_L].xy());
        let angle = (b.y - a.y).atan2(b.x - a.x);
        // Bounding box in the face-aligned frame.
        let (lo, hi) = pts.iter().fold((Vec2::new(f32::MAX, f32::MAX), Vec2::new(f32::MIN, f32::MIN)), |(lo, hi), p| {
            let r = p.xy().rotate(-angle);
            (Vec2::new(lo.x.min(r.x), lo.y.min(r.y)), Vec2::new(hi.x.max(r.x), hi.y.max(r.y)))
        });
        let center = lo.mid(hi).rotate(angle);
        Roi { center, side: (hi.x - lo.x).max(hi.y - lo.y) * 1.5, angle }
    }
}

/// Engine-neutral regions from a FaceMesh result.
pub fn regions_from_mesh(pts: &[Vec3]) -> FaceRegions {
    let p = |i: usize| pts[i].xy();
    let ring = |idx: &[usize]| idx.iter().map(|&i| p(i)).collect::<Vec<_>>();
    let brow = |(up, lo): ([usize; 5], [usize; 5])| up.iter().zip(lo.iter()).map(|(&u, &l)| p(u).mid(p(l))).collect::<Vec<_>>();
    let mut r = FaceRegions {
        oval: ring(&mesh::OVAL),
        eye_a: ring(&mesh::EYE_R),
        eye_b: ring(&mesh::EYE_L),
        pupil_a: None,
        pupil_b: None,
        brow_a: brow(mesh::BROW_R),
        brow_b: brow(mesh::BROW_L),
        lips_outer: ring(&mesh::LIPS_OUTER),
        lips_inner: ring(&mesh::LIPS_INNER),
        nose_tip: p(mesh::NOSE_TIP),
        nose_bridge: p(mesh::NOSE_BRIDGE),
        forehead: p(mesh::FOREHEAD),
        chin: p(mesh::CHIN),
    };
    // A strongly turned or mirrored face can put the subject's right eye on the right.
    if r.eye_center_a().x > r.eye_center_b().x {
        std::mem::swap(&mut r.eye_a, &mut r.eye_b);
        std::mem::swap(&mut r.brow_a, &mut r.brow_b);
    }
    r
}

/// Head angles from the 3D mesh (z in pixels, negative toward the camera).
pub fn angles_from_mesh(pts: &[Vec3]) -> HeadAngles {
    let flip_z = |v: Vec3| Vec3::new(v.x, v.y, -v.z); // z toward the camera
    let x_axis = (flip_z(pts[mesh::EYE_OUTER_L]) - flip_z(pts[mesh::EYE_OUTER_R])) + (flip_z(pts[mesh::CHEEK_L]) - flip_z(pts[mesh::CHEEK_R]));
    let y_axis = flip_z(pts[mesh::CHIN]) - flip_z(pts[mesh::FOREHEAD]);
    let x = x_axis.norm();
    let y = (y_axis - x * y_axis.dot(x)).norm();
    // Face forward (toward the viewer for a frontal face) = x × y in a y-down, z-toward-camera frame.
    let n = x.cross(y);
    HeadAngles { yaw: n.x.atan2(n.z), pitch: n.y.atan2((n.x * n.x + n.z * n.z).sqrt()), roll: x.y.atan2(x.x) }
}

/// Pupil estimate: centroid of the darkest pixels inside an eye contour.
pub fn find_pupil(frame: &Frame, eye: &[Vec2]) -> Option<Vec2> {
    let (lo, hi) = bounds(eye)?;
    let (x0, y0) = (lo.x.floor().max(0.0) as i32, lo.y.floor().max(0.0) as i32);
    let (x1, y1) = (hi.x.ceil().min(frame.width as f32 - 1.0) as i32, hi.y.ceil().min(frame.height as f32 - 1.0) as i32);
    if x1 - x0 < 4 || y1 - y0 < 2 {
        return None;
    }
    let stride = frame.width as usize * 4;
    // Search inside the eye opening pulled in from the lids and corners: the lash line and
    // the corner shadows are as dark as the iris and move with every blink, dragging the
    // centroid around while the eye itself holds still.
    let c = centroid(eye);
    let inner: Vec<Vec2> = eye.iter().map(|p| Vec2::new(c.x + (p.x - c.x) * 0.85, c.y + (p.y - c.y) * 0.7)).collect();
    let mut samples: Vec<(f32, f32, f32)> = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let pt = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            if !point_in_polygon(pt, &inner) {
                continue;
            }
            let i = y as usize * stride + x as usize * 4;
            let l = 0.114 * frame.data[i] as f32 + 0.587 * frame.data[i + 1] as f32 + 0.299 * frame.data[i + 2] as f32;
            samples.push((pt.x, pt.y, l));
        }
    }
    if samples.len() < 6 {
        return None;
    }
    let mut ls: Vec<f32> = samples.iter().map(|s| s.2).collect();
    ls.sort_by(|a, b| a.total_cmp(b));
    // The iris covers roughly a third of an open eye; the 10th percentile is safely inside it.
    let dark = ls[ls.len() / 10];
    let bright = ls[ls.len() * 3 / 4];
    if bright - dark < 12.0 {
        return None;
    }
    let (mut sx, mut sy, mut sw) = (0.0, 0.0, 0.0);
    for (x, y, l) in samples {
        let wgt = ((bright - l) / (bright - dark)).clamp(0.0, 1.0).powi(3);
        sx += x * wgt;
        sy += y * wgt;
        sw += wgt;
    }
    (sw > 0.0).then(|| Vec2::new(sx / sw, sy / sw))
}

pub fn point_in_polygon(p: Vec2, poly: &[Vec2]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    inside
}

impl LandmarkEngine for MediaPipeEngine {
    fn name(&self) -> &'static str {
        "MediaPipe FaceMesh"
    }

    fn detect(&mut self, frame: &Frame) -> Option<FaceObservation> {
        let mut fresh = false;
        if self.roi.is_none() {
            if self.cooldown > 0 {
                self.cooldown -= 1;
                return None;
            }
            self.roi = self.find_face(frame);
            fresh = true;
            if self.roi.is_none() {
                self.cooldown = 2;
                return None;
            }
        }
        let roi = self.roi?;
        let mut result = self.landmarks(frame, roi).filter(|(s, _)| *s >= MESH_THRESHOLD);
        if result.is_none() && !fresh {
            // Lost the tracked crop (fast move): re-detect on this same frame.
            self.roi = self.find_face(frame);
            if let Some(r) = self.roi {
                result = self.landmarks(frame, r).filter(|(s, _)| *s >= MESH_THRESHOLD);
            }
        }
        let Some((score, pts)) = result else {
            self.roi = None;
            self.cooldown = 1;
            return None;
        };
        let next = Self::next_roi(&pts);
        self.roi = (next.side > 8.0 && next.side.is_finite()).then_some(next);
        let mut regions = regions_from_mesh(&pts);
        if !regions.is_plausible(frame.width, frame.height) {
            self.roi = None;
            return None;
        }
        regions.pupil_a = find_pupil(frame, &regions.eye_a);
        regions.pupil_b = find_pupil(frame, &regions.eye_b);
        Some(FaceObservation { score, regions, angles: Some(angles_from_mesh(&pts)) })
    }

    fn reset(&mut self) {
        self.roi = None;
        self.cooldown = 0;
    }
}

// ------------------------------------------------------------------ Apple Vision

#[cfg(target_os = "macos")]
mod vision {
    use super::{FaceObservation, FaceRegions, LandmarkEngine};
    use crate::face::{centroid, Vec2};
    use crate::frame::Frame;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::AllocAnyThread;
    use objc2_core_foundation::{CFRetained, CGSize};
    use objc2_core_video::{
        kCVPixelFormatType_32BGRA, kCVReturnSuccess, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
        CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSArray, NSDictionary};
    use objc2_vision::{VNDetectFaceLandmarksRequest, VNFaceLandmarkRegion2D, VNImageRequestHandler, VNRequest};
    use std::ptr::NonNull;

    pub struct VisionEngine {
        request: Retained<VNDetectFaceLandmarksRequest>,
        input: Option<(u32, u32, CFRetained<CVPixelBuffer>)>,
    }

    // Only used from the thread that owns the engine.
    unsafe impl Send for VisionEngine {}

    fn region(r: Option<Retained<VNFaceLandmarkRegion2D>>, w: f64, h: f64) -> Vec<Vec2> {
        let Some(r) = r else { return vec![] };
        unsafe {
            let n = r.pointCount();
            if n == 0 {
                return vec![];
            }
            let pts = r.pointsInImageOfSize(CGSize { width: w, height: h });
            // Vision's origin is bottom-left.
            (0..n).map(|i| {
                let p = *pts.as_ptr().add(i);
                Vec2::new(p.x as f32, (h - p.y) as f32)
            })
            .collect()
        }
    }

    impl VisionEngine {
        pub fn new() -> Option<Self> {
            let request = unsafe { VNDetectFaceLandmarksRequest::new() };
            Some(Self { request, input: None })
        }

        fn buffer(&mut self, w: u32, h: u32) -> Option<&CVPixelBuffer> {
            if !matches!(&self.input, Some((iw, ih, _)) if *iw == w && *ih == h) {
                let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
                let r = unsafe { CVPixelBufferCreate(None, w as usize, h as usize, kCVPixelFormatType_32BGRA, None, NonNull::from(&mut raw)) };
                if r != kCVReturnSuccess {
                    return None;
                }
                self.input = Some((w, h, unsafe { CFRetained::from_raw(NonNull::new(raw)?) }));
            }
            self.input.as_ref().map(|(_, _, pb)| &**pb)
        }
    }

    impl LandmarkEngine for VisionEngine {
        fn name(&self) -> &'static str {
            "Apple Vision"
        }

        fn detect(&mut self, frame: &Frame) -> Option<FaceObservation> {
            let (w, h) = (frame.width, frame.height);
            let request = self.request.clone();
            let pb = self.buffer(w, h)?;
            unsafe {
                if CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags(0)) != kCVReturnSuccess {
                    return None;
                }
                let base = CVPixelBufferGetBaseAddress(pb) as *mut u8;
                let stride = CVPixelBufferGetBytesPerRow(pb);
                let row = (w * 4) as usize;
                for y in 0..h as usize {
                    std::ptr::copy_nonoverlapping(frame.data.as_ptr().add(y * row), base.add(y * stride), row);
                }
                CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags(0));
            }
            autoreleasepool(|_| {
                let handler = unsafe { VNImageRequestHandler::initWithCVPixelBuffer_options(VNImageRequestHandler::alloc(), pb, &NSDictionary::new()) };
                let r: &VNRequest = &request;
                if let Err(e) = handler.performRequests_error(&NSArray::from_slice(&[r])) {
                    log::debug!("vision landmarks failed: {e:?}");
                    return None;
                }
                let results = unsafe { request.results() }?;
                // Largest face wins.
                let obs = results.iter().max_by(|a, b| {
                    let (ra, rb) = unsafe { (a.boundingBox(), b.boundingBox()) };
                    (ra.size.width * ra.size.height).total_cmp(&(rb.size.width * rb.size.height))
                })?;
                let lm = unsafe { obs.landmarks() }?;
                let (fw, fh) = (w as f64, h as f64);
                let score = unsafe { obs.confidence() };
                let contour = region(unsafe { lm.faceContour() }, fw, fh);
                let mut eye_a = region(unsafe { lm.leftEye() }, fw, fh);
                let mut eye_b = region(unsafe { lm.rightEye() }, fw, fh);
                let mut brow_a = region(unsafe { lm.leftEyebrow() }, fw, fh);
                let mut brow_b = region(unsafe { lm.rightEyebrow() }, fw, fh);
                let mut pupil_a = region(unsafe { lm.leftPupil() }, fw, fh).first().copied();
                let mut pupil_b = region(unsafe { lm.rightPupil() }, fw, fh).first().copied();
                if centroid(&eye_a).x > centroid(&eye_b).x {
                    std::mem::swap(&mut eye_a, &mut eye_b);
                    std::mem::swap(&mut brow_a, &mut brow_b);
                    std::mem::swap(&mut pupil_a, &mut pupil_b);
                }
                let lips_outer = region(unsafe { lm.outerLips() }, fw, fh);
                let lips_inner = region(unsafe { lm.innerLips() }, fw, fh);
                let nose = region(unsafe { lm.nose() }, fw, fh);
                let crest = region(unsafe { lm.noseCrest() }, fw, fh);
                if contour.len() < 3 || eye_a.len() < 4 || eye_b.len() < 4 || lips_outer.len() < 4 {
                    return None;
                }
                // Brows outer end first.
                let mid_x = (centroid(&eye_a).x + centroid(&eye_b).x) / 2.0;
                let outer_first = |mut b: Vec<Vec2>| {
                    if b.len() > 1 && (b[0].x - mid_x).abs() < (b[b.len() - 1].x - mid_x).abs() {
                        b.reverse();
                    }
                    b
                };
                // Vision's contour is the jaw only: close it over the forehead.
                let chin = *contour.iter().max_by(|a, b| a.y.total_cmp(&b.y))?;
                let eyes_mid = centroid(&eye_a).mid(centroid(&eye_b));
                let up = (eyes_mid - chin).norm();
                let forehead = eyes_mid + up * (eyes_mid.dist(chin) * 0.75);
                let mut oval = contour.clone();
                let (first, last) = (oval[0], oval[oval.len() - 1]);
                let mid = first.mid(last);
                for k in 1..8 {
                    let t = k as f32 / 8.0;
                    let ang = std::f32::consts::PI * t;
                    let half = (last - first) * 0.5;
                    let p = mid + half * ang.cos() + (forehead - mid) * ang.sin();
                    oval.push(p);
                }
                let nose_tip = nose.iter().copied().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap_or(eyes_mid);
                let nose_bridge = crest.first().copied().unwrap_or(eyes_mid);
                let regions = FaceRegions {
                    oval,
                    eye_a,
                    eye_b,
                    pupil_a,
                    pupil_b,
                    brow_a: outer_first(brow_a),
                    brow_b: outer_first(brow_b),
                    lips_outer,
                    lips_inner,
                    nose_tip,
                    nose_bridge,
                    forehead,
                    chin,
                };
                // Vision's yaw/pitch are coarse (quantized on older OS revisions); the tracker
                // estimates the pose from the landmarks instead.
                let angles = None;
                Some(FaceObservation { score, regions, angles })
            })
        }

        fn reset(&mut self) {}
    }
}

#[cfg(not(target_os = "macos"))]
mod vision {
    pub struct VisionEngine;
    impl VisionEngine {
        pub fn new() -> Option<Self> {
            None
        }
    }
    impl super::LandmarkEngine for VisionEngine {
        fn name(&self) -> &'static str {
            "Apple Vision"
        }
        fn detect(&mut self, _frame: &crate::frame::Frame) -> Option<super::FaceObservation> {
            None
        }
        fn reset(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_match_blazeface_heads() {
        let a = blazeface_anchors();
        assert_eq!(a.len(), 896);
        assert_eq!(a[0], (0.5 / 16.0, 0.5 / 16.0));
        assert_eq!(a[512], (0.5 / 8.0, 0.5 / 8.0));
    }

    #[test]
    fn square_sampling_rotates() {
        // Left half red, right half blue (BGRA).
        let (w, h) = (64u32, 64u32);
        let mut data = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if x < 32 {
                    data[i + 2] = 255;
                } else {
                    data[i] = 255;
                }
                data[i + 3] = 255;
            }
        }
        let f = Frame::new(w, h, data);
        let mut out = Vec::new();
        sample_square(&f, Roi { center: Vec2::new(32.0, 32.0), side: 40.0, angle: 0.0 }, 8, &mut out);
        assert!(out[0] > 0.9 && out[2 * 64] < 0.1, "top-left is red");
        assert!(out[7] < 0.1 && out[2 * 64 + 7] > 0.9, "top-right is blue");
        // Rotated 180°: sides swap.
        sample_square(&f, Roi { center: Vec2::new(32.0, 32.0), side: 40.0, angle: std::f32::consts::PI }, 8, &mut out);
        assert!(out[0] < 0.1 && out[7] > 0.9);
    }

    #[test]
    fn pupil_found_in_dark_blob() {
        let (w, h) = (80u32, 40u32);
        let mut data = vec![220u8; (w * h * 4) as usize];
        for y in 14..26 {
            for x in 46..56 {
                let i = ((y * w + x) * 4) as usize;
                data[i..i + 3].copy_from_slice(&[20, 20, 20]);
            }
        }
        let f = Frame::new(w, h, data);
        let eye = vec![Vec2::new(10.0, 20.0), Vec2::new(40.0, 8.0), Vec2::new(70.0, 20.0), Vec2::new(40.0, 32.0)];
        let p = find_pupil(&f, &eye).expect("pupil");
        assert!((p.x - 51.0).abs() < 3.0 && (p.y - 20.0).abs() < 3.0, "{p:?}");
    }

    #[test]
    fn mesh_angles_for_frontal_and_turned_faces() {
        let mut pts = vec![Vec3::default(); 468];
        let set = |pts: &mut Vec<Vec3>, i: usize, x: f32, y: f32, z: f32| pts[i] = Vec3::new(x, y, z);
        // Frontal face: eyes level, chin below forehead, all at the same depth.
        set(&mut pts, mesh::EYE_OUTER_R, -30.0, 0.0, 0.0);
        set(&mut pts, mesh::EYE_OUTER_L, 30.0, 0.0, 0.0);
        set(&mut pts, mesh::CHEEK_R, -50.0, 10.0, 10.0);
        set(&mut pts, mesh::CHEEK_L, 50.0, 10.0, 10.0);
        set(&mut pts, mesh::FOREHEAD, 0.0, -50.0, 0.0);
        set(&mut pts, mesh::CHIN, 0.0, 60.0, 0.0);
        let a = angles_from_mesh(&pts);
        assert!(a.yaw.abs() < 0.01 && a.pitch.abs() < 0.01 && a.roll.abs() < 0.01, "{a:?}");
        // Turn the nose toward image-right: the image-right side moves away (z grows,
        // MediaPipe z is positive away from the camera).
        set(&mut pts, mesh::EYE_OUTER_L, 26.0, 0.0, 15.0);
        set(&mut pts, mesh::EYE_OUTER_R, -26.0, 0.0, -15.0);
        set(&mut pts, mesh::CHEEK_L, 43.0, 10.0, 35.0);
        set(&mut pts, mesh::CHEEK_R, -43.0, 10.0, -15.0);
        let t = angles_from_mesh(&pts);
        assert!(t.yaw > 0.3, "yaw toward image right: {t:?}");
        // Tilt the chin toward the camera = looking up? No: chin closer (negative z) and
        // forehead farther means the face points up.
        set(&mut pts, mesh::EYE_OUTER_L, 30.0, 0.0, 0.0);
        set(&mut pts, mesh::EYE_OUTER_R, -30.0, 0.0, 0.0);
        set(&mut pts, mesh::CHEEK_L, 50.0, 10.0, 10.0);
        set(&mut pts, mesh::CHEEK_R, -50.0, 10.0, 10.0);
        set(&mut pts, mesh::FOREHEAD, 0.0, -45.0, 25.0);
        set(&mut pts, mesh::CHIN, 0.0, 55.0, -25.0);
        let up = angles_from_mesh(&pts);
        assert!(up.pitch < -0.2, "chin forward = looking up (negative pitch): {up:?}");
    }

    #[test]
    fn polygon_contains() {
        let sq = [Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(0.0, 10.0)];
        assert!(point_in_polygon(Vec2::new(5.0, 5.0), &sq));
        assert!(!point_in_polygon(Vec2::new(15.0, 5.0), &sq));
    }

    /// Runs the shipped MediaPipe models on a synthetic frame: they must load and run, and
    /// must not hallucinate a face in flat grey.
    #[test]
    fn mediapipe_models_load_and_run() {
        let Some(dir) = models_dir() else {
            eprintln!("face models not installed; skipping");
            return;
        };
        let mut e = MediaPipeEngine::load(&dir).expect("load");
        let f = Frame::new(320, 180, vec![128u8; 320 * 180 * 4]);
        assert!(e.find_face(&f).is_none());
        let (score, pts) = e.landmarks(&f, Roi { center: Vec2::new(160.0, 90.0), side: 120.0, angle: 0.0 }).expect("mesh runs");
        assert_eq!(pts.len(), 468);
        assert!(score < 0.5, "no face in grey: {score}");
    }
}
