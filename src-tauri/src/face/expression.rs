//! Facial expression from landmarks: blinks, gaze, mouth opening, smile, brows and an
//! overall mood.
//!
//! Every measurement is taken in a roll-corrected frame and in units of the distance
//! between the eyes, so it does not depend on head tilt or distance from the camera.
//! Faces differ (resting eye openness, mouth width, brow height), so the analyzer keeps a
//! per-person neutral baseline: it seeds from the first second of tracking, then adapts
//! slowly while the face is relaxed. "Calibrate" re-captures it on demand.

use super::detection::FaceRegions;
use super::tracking::OneEuro;
use super::{bounds, centroid, smoothstep, Vec2};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mood {
    #[default]
    Neutral,
    Happy,
    Surprised,
    Angry,
    Sad,
    Sleepy,
}

/// Avatar-ready expression parameters. "a" / "b" are the image-left / image-right features.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Expression {
    /// 0 = open, 1 = closed.
    pub blink_a: f32,
    pub blink_b: f32,
    /// Where the eyes look, -1..1 (x toward the image's right, y down).
    pub gaze_x: f32,
    pub gaze_y: f32,
    /// 0 = closed, 1 = wide open.
    pub mouth_open: f32,
    /// -1 = frown, 1 = broad smile.
    pub smile: f32,
    /// -1 = lowered / furrowed, 1 = raised.
    pub brow_a: f32,
    pub brow_b: f32,
    pub mood: Mood,
    pub mood_strength: f32,
    /// The tracked lip shape, for avatars that follow the lips exactly (`None` when idle).
    #[serde(skip)]
    pub mouth: Option<MouthShape>,
}

impl Expression {
    /// Scale the expressive channels (blinks are left alone so eyes still close fully).
    pub fn amplified(mut self, k: f32) -> Self {
        self.mouth_open = (self.mouth_open * k).clamp(0.0, 1.0);
        self.smile = (self.smile * k).clamp(-1.0, 1.0);
        self.brow_a = (self.brow_a * k).clamp(-1.0, 1.0);
        self.brow_b = (self.brow_b * k).clamp(-1.0, 1.0);
        self.gaze_x = (self.gaze_x * k.sqrt()).clamp(-1.0, 1.0);
        self.gaze_y = (self.gaze_y * k.sqrt()).clamp(-1.0, 1.0);
        self.mouth = self.mouth.map(|m| m.amplified(k));
        self
    }

    /// Ease toward a neutral face (used while tracking is lost).
    pub fn relax(self, t: f32) -> Self {
        let l = |a: f32| a * (1.0 - t);
        Self {
            blink_a: l(self.blink_a),
            blink_b: l(self.blink_b),
            gaze_x: l(self.gaze_x),
            gaze_y: l(self.gaze_y),
            mouth_open: l(self.mouth_open),
            smile: l(self.smile),
            brow_a: l(self.brow_a),
            brow_b: l(self.brow_b),
            mood: if t > 0.5 { Mood::Neutral } else { self.mood },
            mood_strength: l(self.mood_strength),
            mouth: if t >= 1.0 { None } else { self.mouth.map(|m| m.relaxed(t)) },
        }
    }
}

/// Samples along each lip edge between the mouth corners.
pub const LIP_SAMPLES: usize = 7;
/// Points in a [`MouthShape`] contour.
pub const LIP_RING: usize = 2 * LIP_SAMPLES + 2;

/// The user's lips, ready to drive an avatar's mouth. Each contour starts at the image-left
/// corner, runs along the upper edge to the image-right corner (index `LIP_SAMPLES + 1`) and
/// back along the lower edge. The lips are seen from the front: roll removed and the head's
/// turn unwrapped. Units are half the relaxed mouth width, centered between the corners
/// (relaxed corners sit near (±1, 0)), y down. `inner` is the opening between the lips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouthShape {
    pub outer: [Vec2; LIP_RING],
    pub inner: [Vec2; LIP_RING],
}

impl MouthShape {
    /// A relaxed, closed mouth.
    pub fn neutral() -> Self {
        let mut outer = [Vec2::ZERO; LIP_RING];
        let mut inner = [Vec2::ZERO; LIP_RING];
        outer[0] = Vec2::new(-1.0, 0.0);
        outer[LIP_SAMPLES + 1] = Vec2::new(1.0, 0.0);
        inner[0] = Vec2::new(-0.9, 0.0);
        inner[LIP_SAMPLES + 1] = Vec2::new(0.9, 0.0);
        for i in 0..LIP_SAMPLES {
            let t = (i + 1) as f32 / (LIP_SAMPLES + 1) as f32;
            let bump = (t * std::f32::consts::PI).sin().powf(0.6);
            let x = -1.0 + 2.0 * t;
            outer[1 + i] = Vec2::new(x, -0.3 * bump);
            outer[LIP_RING - 1 - i] = Vec2::new(x, 0.36 * bump);
            inner[1 + i] = Vec2::new(x * 0.9, 0.0);
            inner[LIP_RING - 1 - i] = Vec2::new(x * 0.9, 0.0);
        }
        Self { outer, inner }
    }

    /// The upper and lower edge points at sample `i` (0..LIP_SAMPLES, left to right).
    pub fn edge(c: &[Vec2; LIP_RING], i: usize) -> (Vec2, Vec2) {
        (c[1 + i], c[LIP_RING - 1 - i])
    }

    /// Largest opening between the lips.
    pub fn gap(&self) -> f32 {
        (0..LIP_SAMPLES).map(|i| {
            let (t, b) = Self::edge(&self.inner, i);
            b.y - t.y
        })
        .fold(0.0, f32::max)
    }

    /// Scale the opening (and how far the lower lip drops with it).
    pub fn amplified(mut self, k: f32) -> Self {
        let k = k.clamp(0.3, 2.0);
        for i in 0..LIP_SAMPLES {
            let (t, b) = Self::edge(&self.inner, i);
            let mid = (t.y + b.y) / 2.0;
            let half = (b.y - t.y) / 2.0;
            let extra = half * (k - 1.0);
            self.inner[1 + i].y = mid - half - extra;
            self.inner[LIP_RING - 1 - i].y = mid + half + extra;
            self.outer[1 + i].y -= extra;
            self.outer[LIP_RING - 1 - i].y += extra;
        }
        self
    }

    /// Ease toward the relaxed mouth (t = 1: relaxed).
    pub fn relaxed(mut self, t: f32) -> Self {
        let n = Self::neutral();
        let t = t.clamp(0.0, 1.0);
        for (a, b) in self.outer.iter_mut().zip(n.outer).chain(self.inner.iter_mut().zip(n.inner)) {
            *a = a.lerp(b, t);
        }
        self
    }

    fn map(mut self, f: impl Fn(Vec2) -> Vec2) -> Self {
        for p in self.outer.iter_mut().chain(self.inner.iter_mut()) {
            *p = f(*p);
        }
        self
    }
}

/// Resample a closed lip contour: left corner, upper edge, right corner, lower edge.
fn lip_ring(pts: &[Vec2]) -> Option<[Vec2; LIP_RING]> {
    let n = pts.len();
    if n < 4 {
        return None;
    }
    let il = (0..n).min_by(|&a, &b| pts[a].x.total_cmp(&pts[b].x))?;
    let ir = (0..n).max_by(|&a, &b| pts[a].x.total_cmp(&pts[b].x))?;
    if il == ir || !(pts[ir].x - pts[il].x).is_finite() || pts[ir].x - pts[il].x < 1e-4 {
        return None;
    }
    // The two chains from the left corner to the right corner.
    let chain = |forward: bool| -> Vec<Vec2> {
        let mut v = vec![pts[il]];
        let mut i = il;
        while i != ir {
            i = if forward { (i + 1) % n } else { (i + n - 1) % n };
            v.push(pts[i]);
        }
        v
    };
    let (c1, c2) = (chain(true), chain(false));
    let mean_y = |c: &[Vec2]| c.iter().map(|p| p.y).sum::<f32>() / c.len() as f32;
    let (upper, lower) = if mean_y(&c1) <= mean_y(&c2) { (c1, c2) } else { (c2, c1) };
    let y_at = |c: &[Vec2], x: f32| -> f32 {
        for w in c.windows(2) {
            let (a, b) = (w[0], w[1]);
            if (a.x <= x && x <= b.x) || (b.x <= x && x <= a.x) {
                let t = if (b.x - a.x).abs() > 1e-6 { (x - a.x) / (b.x - a.x) } else { 0.5 };
                return a.y + (b.y - a.y) * t;
            }
        }
        c.iter().min_by(|a, b| (a.x - x).abs().total_cmp(&(b.x - x).abs())).map_or(0.0, |p| p.y)
    };
    let (l, r) = (pts[il], pts[ir]);
    let mut out = [Vec2::ZERO; LIP_RING];
    out[0] = l;
    out[LIP_SAMPLES + 1] = r;
    for i in 0..LIP_SAMPLES {
        let t = (i + 1) as f32 / (LIP_SAMPLES + 1) as f32;
        let x = l.x + (r.x - l.x) * t;
        let (top, bottom) = (y_at(&upper, x), y_at(&lower, x));
        // Lips never cross: a noisy closed mouth collapses onto its center line.
        let (top, bottom) = if top > bottom { ((top + bottom) / 2.0, (top + bottom) / 2.0) } else { (top, bottom) };
        out[1 + i] = Vec2::new(x, top);
        out[LIP_RING - 1 - i] = Vec2::new(x, bottom);
    }
    Some(out)
}

/// The lips seen from the front, in frontal eye-distance units and centered between the
/// mouth corners, plus the current half mouth width. The head's turn is unwrapped with a
/// cylinder model of the face around the mouth.
pub fn lips_frontal(r: &FaceRegions, yaw: f32, pitch: f32) -> Option<(MouthShape, f32)> {
    let yaw = if yaw.is_finite() { yaw.clamp(-1.0, 1.0) } else { 0.0 };
    let cp = if pitch.is_finite() { pitch.clamp(-0.8, 0.8).cos() } else { 1.0 };
    let cy = yaw.cos();
    let origin = r.eye_center_a().mid(r.eye_center_b());
    // The eye distance shrinks by cos(yaw) as the head turns: divide it back out.
    let unit = r.eye_distance() / cy;
    let roll = r.roll();
    let tf = |p: &Vec2| (*p - origin).rotate(-roll) * (1.0 / unit);
    let outer: Vec<Vec2> = r.lips_outer.iter().map(tf).collect();
    let inner: Vec<Vec2> = r.lips_inner.iter().map(tf).collect();
    // Lips lie on a cylinder of radius R (frontal eye distances) around the face's vertical
    // axis: x = axis + R·sin(φ + yaw). Solve the axis from the corners, then move each point
    // to its frontal position R·sin(φ).
    const R: f32 = 1.0;
    let (xl, xr) = outer.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.x), hi.max(p.x)));
    if !(xr - xl).is_finite() || xr - xl < 1e-4 {
        return None;
    }
    let sin_c = ((xr - xl) / (2.0 * R * cy)).clamp(0.02, 0.95);
    let axis = (xl + xr) / 2.0 - R * yaw.sin() * (1.0 - sin_c * sin_c).sqrt();
    let unwrap = |p: &Vec2| {
        let phi = ((p.x - axis) / R).clamp(-0.999, 0.999).asin() - yaw;
        Vec2::new(R * phi.sin(), p.y / cp)
    };
    let outer = lip_ring(&outer.iter().map(unwrap).collect::<Vec<_>>())?;
    let inner = match lip_ring(&inner.iter().map(unwrap).collect::<Vec<_>>()) {
        Some(i) => i,
        None => {
            // No inner contour: a closed mouth along the middle of the lips.
            let mut i = outer;
            for k in 0..LIP_SAMPLES {
                let (t, b) = MouthShape::edge(&outer, k);
                let mid = (t.y + b.y) / 2.0;
                i[1 + k].y = mid;
                i[LIP_RING - 1 - k].y = mid;
            }
            i
        }
    };
    let (l, rc) = (outer[0], outer[LIP_SAMPLES + 1]);
    let center = l.mid(rc);
    let half = (rc.x - l.x) / 2.0;
    Some((MouthShape { outer, inner }.map(|p| p - center), half.max(1e-3)))
}

/// Raw, roll-corrected measurements in eye-distance units.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Metrics {
    pub eye_open_a: f32,
    pub eye_open_b: f32,
    /// Inner-lip gap / mouth width.
    pub mouth_gap: f32,
    pub mouth_width: f32,
    /// How far the mouth corners sit above the lip center (positive = up).
    pub corner_lift: f32,
    /// Brow-to-eye distance.
    pub brow_a: f32,
    pub brow_b: f32,
    pub gaze: Option<Vec2>,
    /// Per-eye pupil offsets (the average is `gaze`).
    pub gaze_a: Option<Vec2>,
    pub gaze_b: Option<Vec2>,
}

/// How far (in eye half-widths) a pupil can move up or down from the corner line: the
/// vertical gaze is scaled by this so both axes span about -1..1.
const GAZE_Y_SPAN: f32 = 0.35;

/// Measure a face turned by `yaw` and tilted by `pitch` (radians). Horizontal distances are
/// in eye distances; vertical ones are corrected for the turn (which shrinks the eye
/// distance but not heights) and the tilt (which shrinks heights), so a turned head does not
/// read as raised brows or an open mouth.
pub fn measure(r: &FaceRegions, yaw: f32, pitch: f32) -> Option<Metrics> {
    let origin = r.eye_center_a().mid(r.eye_center_b());
    let unit = r.eye_distance();
    let roll = r.roll();
    let fin = |v: f32, lim: f32| if v.is_finite() { v.clamp(-lim, lim) } else { 0.0 };
    let ky = fin(yaw, 1.0).cos() / fin(pitch, 0.8).cos();
    let tf = |p: Vec2| {
        let q = (p - origin).rotate(-roll) * (1.0 / unit);
        Vec2::new(q.x, q.y * ky)
    };
    let tf_all = |v: &[Vec2]| v.iter().map(|p| tf(*p)).collect::<Vec<_>>();
    let (ea, eb) = (tf_all(&r.eye_a), tf_all(&r.eye_b));
    let open = |e: &[Vec2]| {
        let (lo, hi) = bounds(e)?;
        Some((hi.y - lo.y) / (hi.x - lo.x).max(1e-3))
    };
    let outer = tf_all(&r.lips_outer);
    let inner = tf_all(&r.lips_inner);
    let (olo, ohi) = bounds(&outer)?;
    let mouth_width = ohi.x - olo.x;
    let gap = if inner.len() >= 3 { bounds(&inner).map(|(lo, hi)| hi.y - lo.y).unwrap_or(0.0) } else { 0.0 };
    let left = outer.iter().copied().min_by(|a, b| a.x.total_cmp(&b.x))?;
    let right = outer.iter().copied().max_by(|a, b| a.x.total_cmp(&b.x))?;
    let center_y = centroid(&outer).y;
    let corner_lift = center_y - (left.y + right.y) / 2.0;
    let brow = |b: &[Vec2], e: &[Vec2]| -> f32 {
        if b.is_empty() {
            return 0.0;
        }
        centroid(e).y - centroid(b).y
    };
    let (ba, bb) = (tf_all(&r.brow_a), tf_all(&r.brow_b));
    // Pupil offset from the middle of the eye corners, in eye half-widths. The corners stay
    // put while the lids move, so blinks and squints don't read as looking up or down; the
    // vertical offset uses the eye width too (its height shrinks as the eye narrows).
    let gaze_of = |pupil: Option<Vec2>, e: &[Vec2]| -> Option<Vec2> {
        let p = tf(pupil?);
        let l = e.iter().copied().min_by(|a, b| a.x.total_cmp(&b.x))?;
        let rc = e.iter().copied().max_by(|a, b| a.x.total_cmp(&b.x))?;
        let c = l.mid(rc);
        let hw = ((rc.x - l.x) / 2.0).max(1e-3);
        Some(Vec2::new((p.x - c.x) / hw, (p.y - c.y) / (hw * GAZE_Y_SPAN)))
    };
    let (gaze_a, gaze_b) = (gaze_of(r.pupil_a, &ea), gaze_of(r.pupil_b, &eb));
    let gaze = match (gaze_a, gaze_b) {
        (Some(a), Some(b)) => Some(a.mid(b)),
        (a, b) => a.or(b),
    };
    Some(Metrics {
        eye_open_a: open(&ea)?,
        eye_open_b: open(&eb)?,
        mouth_gap: gap / mouth_width.max(1e-3),
        mouth_width,
        corner_lift,
        brow_a: brow(&ba, &ea),
        brow_b: brow(&bb, &eb),
        gaze,
        gaze_a,
        gaze_b,
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct Baseline {
    eye_open: f32,
    mouth_width: f32,
    /// Half the frontal mouth width (frontal eye distances), the unit of [`MouthShape`].
    mouth_half: f32,
    corner_lift: f32,
    brow: f32,
    /// Each pupil's resting offset (eyes are rarely symmetric, so they are kept apart:
    /// losing one pupil for a frame must not shift the gaze).
    gaze_a: Vec2,
    gaze_b: Vec2,
    gaze_na: u32,
    gaze_nb: u32,
    samples: u32,
}

impl Baseline {
    fn averaged(&self) -> Baseline {
        let n = self.samples.max(1) as f32;
        let avg = |g: Vec2, k: u32| if k > 0 { g * (1.0 / k as f32) } else { Vec2::default() };
        Baseline {
            eye_open: self.eye_open / n,
            mouth_width: self.mouth_width / n,
            mouth_half: self.mouth_half / n,
            corner_lift: self.corner_lift / n,
            brow: self.brow / n,
            gaze_a: avg(self.gaze_a, self.gaze_na),
            gaze_b: avg(self.gaze_b, self.gaze_nb),
            gaze_na: self.gaze_na.min(1),
            gaze_nb: self.gaze_nb.min(1),
            samples: self.samples,
        }
    }
}

/// Gaze gain over the measured pupil offset, and the soft dead zone that keeps a steady
/// look steady (pupil detection jitters by a few hundredths).
const GAZE_GAIN: f32 = 1.5;
const GAZE_DEADZONE: f32 = 0.05;

/// Shrinks values near zero smoothly: |v| < ~z mostly vanishes, |v| > 2z passes unchanged.
fn soft_zone(v: f32, z: f32) -> f32 {
    v * smoothstep(0.0, 2.0 * z, v.abs())
}

pub struct ExpressionAnalyzer {
    base: Baseline,
    /// Frames left to (re)capture the baseline.
    capturing: u32,
    capture_acc: Baseline,
    f_blink_a: OneEuro,
    f_blink_b: OneEuro,
    f_mouth: OneEuro,
    f_smile: OneEuro,
    f_brow_a: OneEuro,
    f_brow_b: OneEuro,
    f_gx: OneEuro,
    f_gy: OneEuro,
    /// The last gaze seen with an open eye, held through blinks.
    gaze_hold: Vec2,
    closed_for: f32,
    mood_scores: [f32; 6],
    last: Expression,
}

impl Default for ExpressionAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

const SEED_FRAMES: u32 = 20;

impl ExpressionAnalyzer {
    pub fn new() -> Self {
        // Blinks and the mouth must stay snappy; smiles and brows can be steadier.
        Self {
            base: Baseline::default(),
            capturing: SEED_FRAMES,
            capture_acc: Baseline::default(),
            f_blink_a: OneEuro::new(8.0, 4.0),
            f_blink_b: OneEuro::new(8.0, 4.0),
            f_mouth: OneEuro::new(8.0, 4.0),
            f_smile: OneEuro::new(2.5, 1.5),
            f_brow_a: OneEuro::new(2.5, 1.5),
            f_brow_b: OneEuro::new(2.5, 1.5),
            // Gaze: steady when looking at one spot, but a glance (a fast move) gets through.
            f_gx: OneEuro::new(1.2, 0.4),
            f_gy: OneEuro::new(1.2, 0.4),
            gaze_hold: Vec2::default(),
            closed_for: 0.0,
            mood_scores: [0.0; 6],
            last: Expression::default(),
        }
    }

    /// Re-capture the neutral face over the next frames (look at the camera, relaxed).
    pub fn calibrate(&mut self) {
        self.capturing = SEED_FRAMES;
        self.capture_acc = Baseline::default();
    }


    /// Read the expression of a face turned by `yaw` and tilted by `pitch` (radians).
    pub fn update(&mut self, r: &FaceRegions, yaw: f32, pitch: f32, dt: f32) -> Expression {
        let Some(m) = measure(r, yaw, pitch) else { return self.last };
        let lips = lips_frontal(r, yaw, pitch);
        let half = lips.map_or(0.0, |l| l.1);
        let eye = m.eye_open_a.max(m.eye_open_b);
        let brow = (m.brow_a + m.brow_b) / 2.0;
        if self.capturing > 0 {
            let a = &mut self.capture_acc;
            a.eye_open += eye;
            a.mouth_width += m.mouth_width;
            a.mouth_half += half;
            a.corner_lift += m.corner_lift;
            a.brow += brow;
            if let Some(g) = m.gaze_a {
                a.gaze_a = a.gaze_a + g;
                a.gaze_na += 1;
            }
            if let Some(g) = m.gaze_b {
                a.gaze_b = a.gaze_b + g;
                a.gaze_nb += 1;
            }
            a.samples += 1;
            self.capturing -= 1;
            if self.capturing == 0 {
                self.base = a.averaged();
                log::debug!("face: expression baseline {:?}", self.base);
            }
        }
        let b = if self.base.samples > 0 {
            self.base
        } else {
            // Until the seed completes, judge against the frames seen so far.
            Baseline { samples: 0, ..self.capture_acc.averaged() }
        };

        // An open eye stays fully open through the landmark jitter (and a slight squint);
        // only a clear narrowing starts a blink.
        let blink = |open: f32| 1.0 - smoothstep(b.eye_open * 0.4, b.eye_open * 0.75, open);
        let (blink_a, blink_b) = (blink(m.eye_open_a), blink(m.eye_open_b));
        let mouth_open = smoothstep(0.04, 0.5, m.mouth_gap);
        let width_term = (m.mouth_width - b.mouth_width) / (0.16 * b.mouth_width.max(0.1));
        let lift_term = (m.corner_lift - b.corner_lift) / 0.05;
        // An "O" mouth narrows without frowning: don't read it as sadness.
        let mut smile = (0.55 * width_term + 0.6 * lift_term).clamp(-1.0, 1.0);
        if smile < 0.0 {
            smile *= 1.0 - mouth_open;
        }
        let brow_rel = |d: f32| ((d - b.brow) / 0.07).clamp(-1.0, 1.0);
        // Gaze from the eyes that are open enough to see the pupil (a closing lid hides it
        // and drags the dark centroid), each against its own resting offset. With no
        // usable eye, keep the last gaze rather than snapping to the center.
        let rel = |g: Option<Vec2>, blink: f32, base: Vec2| g.filter(|_| blink < 0.3).map(|g| g - base);
        let gaze = match (rel(m.gaze_a, blink_a, b.gaze_a), rel(m.gaze_b, blink_b, b.gaze_b)) {
            (Some(a), Some(b)) => Some(a.mid(b)),
            (a, b) => a.or(b),
        };
        if let Some(g) = gaze {
            self.gaze_hold = Vec2::new(soft_zone(g.x * GAZE_GAIN, GAZE_DEADZONE), soft_zone(g.y * GAZE_GAIN, GAZE_DEADZONE));
        }
        let gaze = self.gaze_hold;

        let e = Expression {
            blink_a: self.f_blink_a.filter(blink_a, dt).clamp(0.0, 1.0),
            blink_b: self.f_blink_b.filter(blink_b, dt).clamp(0.0, 1.0),
            gaze_x: self.f_gx.filter(gaze.x.clamp(-1.0, 1.0), dt),
            gaze_y: self.f_gy.filter(gaze.y.clamp(-1.0, 1.0), dt),
            mouth_open: self.f_mouth.filter(mouth_open, dt).clamp(0.0, 1.0),
            smile: self.f_smile.filter(smile, dt).clamp(-1.0, 1.0),
            brow_a: self.f_brow_a.filter(brow_rel(m.brow_a), dt),
            brow_b: self.f_brow_b.filter(brow_rel(m.brow_b), dt),
            mood: Mood::Neutral,
            mood_strength: 0.0,
            // The lips themselves, in half relaxed mouth widths. Not filtered again: the
            // tracker already smooths the landmarks, and extra lag would show as lip-sync
            // delay.
            mouth: lips.filter(|_| b.mouth_half > 1e-3).map(|(shape, _)| {
                let k = 1.0 / b.mouth_half;
                shape.map(|p| Vec2::new((p.x * k).clamp(-1.8, 1.8), (p.y * k).clamp(-1.2, 2.4)))
            }),
        };

        // Slowly follow the relaxed face so lighting or posture changes don't drift.
        if self.base.samples > 0 && self.capturing == 0 {
            let k = (dt / 10.0).min(0.05);
            if eye > self.base.eye_open * 0.7 && eye < self.base.eye_open * 1.4 {
                self.base.eye_open += (eye - self.base.eye_open) * k;
            }
            if e.mouth_open < 0.1 && e.smile.abs() < 0.25 {
                self.base.mouth_width += (m.mouth_width - self.base.mouth_width) * k;
                if half > 0.0 {
                    self.base.mouth_half += (half - self.base.mouth_half) * k;
                }
                self.base.corner_lift += (m.corner_lift - self.base.corner_lift) * k;
            }
            if (brow_rel(brow)).abs() < 0.3 {
                self.base.brow += (brow - self.base.brow) * k * 0.5;
            }
            // Where you usually look (the screen, near the camera) slowly becomes "at the
            // camera", so the avatar keeps eye contact; glances away still show.
            let drift = |base: &mut Vec2, g: Option<Vec2>, blink: f32| {
                if let Some(g) = g.filter(|g| blink < 0.3 && (*g - *base).x.abs() < 0.35 && (*g - *base).y.abs() < 0.5) {
                    *base = *base + (g - *base) * (k * 0.5);
                }
            };
            drift(&mut self.base.gaze_a, m.gaze_a, blink_a);
            drift(&mut self.base.gaze_b, m.gaze_b, blink_b);
        }

        let both_closed = e.blink_a > 0.7 && e.blink_b > 0.7;
        self.closed_for = if both_closed { self.closed_for + dt } else { 0.0 };
        let e = self.classify(e, dt);
        self.last = e;
        e
    }

    fn classify(&mut self, mut e: Expression, dt: f32) -> Expression {
        let brow = (e.brow_a + e.brow_b) / 2.0;
        let happy = smoothstep(0.25, 0.6, e.smile);
        let surprised = (smoothstep(0.3, 0.7, e.mouth_open) * smoothstep(0.05, 0.45, brow)).max(smoothstep(0.55, 0.9, brow) * 0.8);
        let angry = smoothstep(0.25, 0.65, -brow) * (1.0 - happy);
        let sad = smoothstep(0.25, 0.6, -e.smile) * (1.0 - surprised);
        let sleepy = smoothstep(1.0, 1.6, self.closed_for);
        let target = [0.35, happy, surprised, angry, sad, sleepy];
        let k = (dt / 0.25).min(1.0);
        for (s, t) in self.mood_scores.iter_mut().zip(target) {
            *s += (t - *s) * k;
        }
        let (i, &best) = self.mood_scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        e.mood = [Mood::Neutral, Mood::Happy, Mood::Surprised, Mood::Angry, Mood::Sad, Mood::Sleepy][i];
        e.mood_strength = if i == 0 { 0.0 } else { best };
        e
    }
}

#[cfg(test)]
pub mod tests_support {
    use super::FaceRegions;
    /// A relaxed, level synthetic face (eyes 100 px apart).
    pub fn synthetic_face() -> FaceRegions {
        super::tests::synthetic(0.35, 0.0, 90.0, 0.0, 30.0, 0.0)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A schematic face: eyes 100 px apart, controllable openness, mouth and brows.
    pub(crate) fn synthetic(eye_open: f32, mouth_gap: f32, mouth_w: f32, lift: f32, brow: f32, roll: f32) -> FaceRegions {
        let c = Vec2::new(320.0, 240.0);
        let rot = |p: Vec2| c + (p - c).rotate(roll);
        let eye = |cx: f32| -> Vec<Vec2> {
            let (hw, hh) = (22.0, 22.0 * eye_open);
            (0..12).map(|i| {
                let t = i as f32 / 12.0 * std::f32::consts::TAU;
                rot(Vec2::new(cx + hw * t.cos(), 240.0 + hh * t.sin()))
            })
            .collect()
        };
        let lips = |hw: f32, hh: f32, cy: f32, corner: f32| -> Vec<Vec2> {
            (0..16).map(|i| {
                let t = i as f32 / 16.0 * std::f32::consts::TAU;
                let x = hw * t.cos();
                // Corners (|cos| = 1) lift by `corner`.
                rot(Vec2::new(320.0 + x, cy + hh * t.sin() - corner * t.cos().abs().powi(4)))
            })
            .collect()
        };
        let brow_line = |cx: f32| (0..5).map(|i| rot(Vec2::new(cx - 20.0 + i as f32 * 10.0, 240.0 - brow))).collect::<Vec<_>>();
        FaceRegions {
            oval: (0..24).map(|i| {
                let t = i as f32 / 24.0 * std::f32::consts::TAU;
                rot(Vec2::new(320.0 + 120.0 * t.cos(), 280.0 + 160.0 * t.sin()))
            })
            .collect(),
            eye_a: eye(270.0),
            eye_b: eye(370.0),
            pupil_a: None,
            pupil_b: None,
            brow_a: brow_line(270.0),
            brow_b: brow_line(370.0),
            lips_outer: lips(mouth_w / 2.0, 14.0 + mouth_gap / 2.0, 340.0, lift),
            lips_inner: lips(mouth_w / 2.0 - 6.0, mouth_gap / 2.0, 340.0, lift),
            nose_tip: rot(Vec2::new(320.0, 300.0)),
            nose_bridge: rot(Vec2::new(320.0, 240.0)),
            forehead: rot(Vec2::new(320.0, 120.0)),
            chin: rot(Vec2::new(320.0, 440.0)),
        }
    }

    fn settle(an: &mut ExpressionAnalyzer, r: &FaceRegions, n: usize) -> Expression {
        let mut e = Expression::default();
        for _ in 0..n {
            e = an.update(r, 0.0, 0.0, 1.0 / 30.0);
        }
        e
    }

    #[test]
    fn neutral_blink_smile_surprise() {
        let mut an = ExpressionAnalyzer::new();
        let neutral = synthetic(0.35, 0.0, 90.0, 0.0, 30.0, 0.0);
        let e = settle(&mut an, &neutral, 40);
        assert!(an.base.samples > 0);
        assert!(e.blink_a < 0.1 && e.blink_b < 0.1, "{e:?}");
        assert!(e.mouth_open < 0.05 && e.smile.abs() < 0.15 && e.mood == Mood::Neutral, "{e:?}");

        let blink = settle(&mut an, &synthetic(0.05, 0.0, 90.0, 0.0, 30.0, 0.0), 8);
        assert!(blink.blink_a > 0.9 && blink.blink_b > 0.9, "{blink:?}");

        let smile = settle(&mut an, &synthetic(0.3, 4.0, 115.0, 6.0, 30.0, 0.0), 20);
        assert!(smile.smile > 0.6 && smile.mood == Mood::Happy, "{smile:?}");

        let wow = settle(&mut an, &synthetic(0.45, 60.0, 80.0, 0.0, 40.0, 0.0), 20);
        assert!(wow.mouth_open > 0.7 && wow.brow_a > 0.5 && wow.mood == Mood::Surprised, "{wow:?}");
        assert!(wow.smile > -0.3, "an open mouth is not a frown: {wow:?}");
    }

    #[test]
    fn measurements_ignore_roll_and_scale() {
        let a = measure(&synthetic(0.35, 20.0, 90.0, 3.0, 30.0, 0.0), 0.0, 0.0).unwrap();
        let b = measure(&synthetic(0.35, 20.0, 90.0, 3.0, 30.0, 0.5), 0.0, 0.0).unwrap();
        assert!((a.eye_open_a - b.eye_open_a).abs() < 0.03, "{a:?} vs {b:?}");
        assert!((a.mouth_gap - b.mouth_gap).abs() < 0.02);
        assert!((a.brow_a - b.brow_a).abs() < 0.02);
    }

    /// Turn a synthetic face by `yaw` around a vertical cylinder (radius = one eye distance).
    fn turned(mut r: FaceRegions, yaw: f32) -> FaceRegions {
        let pts: Vec<Vec2> = r
            .points()
            .into_iter()
            .map(|p| {
                let phi = ((p.x - 320.0) / 100.0).clamp(-1.0, 1.0).asin();
                Vec2::new(320.0 + 100.0 * (phi + yaw).sin(), p.y)
            })
            .collect();
        r.set_points(&pts);
        r
    }

    #[test]
    fn lip_shape_follows_the_lips() {
        let closed = lips_frontal(&synthetic(0.35, 0.0, 90.0, 0.0, 30.0, 0.0), 0.0, 0.0).unwrap();
        let open = lips_frontal(&synthetic(0.35, 40.0, 90.0, 0.0, 30.0, 0.0), 0.0, 0.0).unwrap();
        // Corners at ±half, the opening shows in the inner contour.
        assert!((closed.1 - 0.45).abs() < 0.02, "half width in eye distances: {}", closed.1);
        assert!(closed.0.gap() < 0.02 && open.0.gap() > 0.3, "{} {}", closed.0.gap(), open.0.gap());
        let (top, bottom) = MouthShape::edge(&open.0.outer, LIP_SAMPLES / 2);
        assert!(top.y < 0.0 && bottom.y > 0.0, "upper lip up, lower lip down");
        // A smile lifts the corners above the lip center.
        let smile = lips_frontal(&synthetic(0.35, 0.0, 90.0, 8.0, 30.0, 0.0), 0.0, 0.0).unwrap();
        let (t, b) = MouthShape::edge(&smile.0.inner, LIP_SAMPLES / 2);
        assert!((t.y + b.y) / 2.0 > 0.05, "corners above the middle: {smile:?}");
        // Tilted heads read the same.
        let rolled = lips_frontal(&synthetic(0.35, 40.0, 90.0, 0.0, 30.0, 0.4), 0.0, 0.0).unwrap();
        assert!((rolled.0.gap() - open.0.gap()).abs() < 0.02 && (rolled.1 - open.1).abs() < 0.02);
    }

    #[test]
    fn turned_heads_keep_their_expression() {
        let level = synthetic(0.35, 40.0, 90.0, 0.0, 30.0, 0.0);
        let a = lips_frontal(&level, 0.0, 0.0).unwrap();
        let ma = measure(&level, 0.0, 0.0).unwrap();
        for yaw in [-0.6f32, 0.6] {
            let t = turned(level.clone(), yaw);
            let b = lips_frontal(&t, yaw, 0.0).unwrap();
            assert!((a.1 - b.1).abs() < 0.03, "width unwrapped at {yaw}: {} vs {}", a.1, b.1);
            assert!((a.0.gap() - b.0.gap()).abs() < 0.03, "gap at {yaw}: {} vs {}", a.0.gap(), b.0.gap());
            for (p, q) in a.0.outer.iter().zip(b.0.outer.iter()) {
                assert!(p.dist(*q) < 0.04, "outer lip at {yaw}: {p:?} vs {q:?}");
            }
            let mb = measure(&t, yaw, 0.0).unwrap();
            assert!((ma.brow_a - mb.brow_a).abs() < 0.01 && (ma.mouth_gap - mb.mouth_gap).abs() < 0.03, "{ma:?} vs {mb:?}");
            // Uncorrected, the same face reads raised brows.
            let raw = measure(&t, 0.0, 0.0).unwrap();
            assert!(raw.brow_a - ma.brow_a > 0.03);
        }
    }

    #[test]
    fn analyzer_reports_the_mouth_in_relaxed_widths() {
        let mut an = ExpressionAnalyzer::new();
        let e = settle(&mut an, &synthetic(0.35, 0.0, 90.0, 0.0, 30.0, 0.0), 30);
        let m = e.mouth.expect("mouth shape");
        assert!((m.outer[0].x + 1.0).abs() < 0.03 && (m.outer[LIP_SAMPLES + 1].x - 1.0).abs() < 0.03, "{m:?}");
        let e = settle(&mut an, &synthetic(0.35, 50.0, 90.0, 0.0, 30.0, 0.0), 3);
        let m = e.mouth.unwrap();
        assert!(m.gap() > 0.9, "opening follows at once: {}", m.gap());
        assert!(m.amplified(1.5).gap() > m.gap() * 1.4);
        assert!(m.relaxed(1.0).gap() < 1e-4);
        assert!(e.relax(1.0).mouth.is_none());
    }

    #[test]
    fn closed_eyes_become_sleepy() {
        let mut an = ExpressionAnalyzer::new();
        settle(&mut an, &synthetic(0.35, 0.0, 90.0, 0.0, 30.0, 0.0), 30);
        let e = settle(&mut an, &synthetic(0.04, 0.0, 90.0, 0.0, 30.0, 0.0), 75);
        assert_eq!(e.mood, Mood::Sleepy, "{e:?}");
    }
}
