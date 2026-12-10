//! "Create from my face": watch the live camera for a few seconds, measure the face and
//! build a 3D human avatar that looks like its owner.
//!
//! ```text
//! raw camera frames ─► landmarks (a fresh engine; the live pipeline keeps running)
//!                   ─► keep frontal, level frames with a closed mouth
//!                   ─► per frame: proportions + colors (skin, lips, eyes, brows, hair, shirt)
//!                   ─► median over the frames ─► Avatar (face shape, colors, hair, facial hair)
//! ```
//!
//! Proportions are compared with adult averages and mapped onto the avatar's Face shape
//! sliders, slightly exaggerated (as a caricaturist would) so the likeness survives the
//! stylized face. Nothing of the camera picture is kept: only the avatar's numbers and colors.

use super::avatar::{Avatar, AvatarStyle, Build, EyeStyle, FaceShape, FacialHair, Glasses, HairStyle, Species};
use super::detection::{point_in_polygon, FaceRegions, HeadAngles};
use super::tracking::estimate_angles_2d;
use super::{bounds, centroid, TrackingEngine, Vec2};
use crate::error::{AppError, AppResult};
use crate::frame::{Frame, FrameSlot};
use serde::Serialize;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ proportions

/// Proportions of one face from frontal landmarks. Lengths are in eye distances (eye center
/// to eye center) unless noted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Proportions {
    /// Widest face width at cheek level.
    pub width: f32,
    /// Eye line to chin.
    pub length: f32,
    /// Face width at 72 % of the way from the eye line to the chin, over `width`.
    pub jaw: f32,
    /// Face width at 90 % of the way to the chin, over `width`.
    pub chin: f32,
    /// Eye line to nose tip, over `length`.
    pub nose: f32,
    /// Eye line to mouth center, over `length`.
    pub mouth: f32,
    pub mouth_width: f32,
    /// Average eye opening width.
    pub eye_width: f32,
    /// Brow line above the eye centers.
    pub brow: f32,
}

/// Adult averages (Farkas' anthropometry, projected the way the landmark ovals run).
const AVERAGE: Proportions = Proportions { width: 2.2, length: 1.85, jaw: 0.83, chin: 0.42, nose: 0.36, mouth: 0.6, mouth_width: 0.82, eye_width: 0.5, brow: 0.33 };

/// Face-space frame: origin between the eyes, x toward the image's right, y down along the
/// face, one unit = the eye distance. Roll is removed.
#[derive(Debug, Clone, Copy)]
struct FaceSpace {
    origin: Vec2,
    d: f32,
    roll: f32,
}

impl FaceSpace {
    fn of(r: &FaceRegions) -> FaceSpace {
        FaceSpace { origin: r.eye_center_a().mid(r.eye_center_b()), d: r.eye_distance(), roll: r.roll() }
    }
    fn to_face(&self, p: Vec2) -> Vec2 {
        (p - self.origin).rotate(-self.roll) * (1.0 / self.d)
    }
    fn to_px(&self, u: Vec2) -> Vec2 {
        self.origin + (u * self.d).rotate(self.roll)
    }
    fn map(&self, pts: &[Vec2]) -> Vec<Vec2> {
        pts.iter().map(|p| self.to_face(*p)).collect()
    }
}

/// Width of a closed polygon along the horizontal line `y`.
fn width_at(poly: &[Vec2], y: f32) -> Option<f32> {
    let n = poly.len();
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        if (a.y <= y) != (b.y <= y) {
            let x = a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
            lo = lo.min(x);
            hi = hi.max(x);
        }
    }
    (hi > lo).then_some(hi - lo)
}

fn x_extent(pts: &[Vec2]) -> f32 {
    bounds(pts).map(|(lo, hi)| hi.x - lo.x).unwrap_or(0.0)
}

/// Proportions of a level, frontal face; `None` when the landmarks don't make sense.
pub fn proportions(r: &FaceRegions) -> Option<Proportions> {
    let fs = FaceSpace::of(r);
    let oval = fs.map(&r.oval);
    let length = fs.to_face(r.chin).y;
    if oval.len() < 8 || !(0.9..3.5).contains(&length) {
        return None;
    }
    let width = (0..=6).filter_map(|i| width_at(&oval, length * (0.05 + 0.06 * i as f32))).fold(0.0f32, f32::max);
    let jaw = width_at(&oval, length * 0.72)?;
    let chin = width_at(&oval, length * 0.9)?;
    let lips = fs.map(&r.lips_outer);
    let eye_width = (x_extent(&fs.map(&r.eye_a)) + x_extent(&fs.map(&r.eye_b))) / 2.0;
    let brow = |b: &[Vec2], e: &[Vec2]| centroid(&fs.map(e)).y - centroid(&fs.map(b)).y;
    let p = Proportions {
        width,
        length,
        jaw: jaw / width.max(0.1),
        chin: chin / width.max(0.1),
        nose: fs.to_face(r.nose_tip).y / length,
        mouth: centroid(&lips).y / length,
        mouth_width: x_extent(&lips),
        eye_width,
        brow: if r.brow_a.is_empty() || r.brow_b.is_empty() { AVERAGE.brow } else { (brow(&r.brow_a, &r.eye_a) + brow(&r.brow_b, &r.eye_b)) / 2.0 },
    };
    let sane = (1.2..3.4).contains(&p.width) && p.jaw < 1.1 && p.chin < 1.0 && (0.15..0.6).contains(&p.nose) && (0.35..0.85).contains(&p.mouth) && (0.3..1.4).contains(&p.mouth_width);
    sane.then_some(p)
}

/// How open the mouth is (inner lip height over mouth width).
fn mouth_gap(r: &FaceRegions) -> f32 {
    let fs = FaceSpace::of(r);
    let inner = fs.map(&r.lips_inner);
    let h = bounds(&inner).map(|(lo, hi)| hi.y - lo.y).unwrap_or(0.0);
    h / x_extent(&fs.map(&r.lips_outer)).max(0.05)
}

/// The avatar's Face shape for measured proportions.
pub fn shape_for(p: &Proportions) -> FaceShape {
    // The relative difference from average that reaches a slider's end. A bit tighter than
    // the population's spread, which exaggerates the likeness mildly.
    let dev = |v: f32, avg: f32, range: f32| (((v / avg - 1.0) / range).clamp(-1.0, 1.0) * 100.0).round() / 100.0;
    let a = AVERAGE;
    FaceShape {
        width: dev(p.width, a.width, 0.1),
        length: dev(p.length, a.length, 0.1),
        jaw: dev(p.jaw, a.jaw, 0.1),
        chin: dev(p.chin, a.chin, 0.25),
        eye_spacing: 0.0,
        eye_height: 0.0,
        brow_height: dev(p.brow, a.brow, 0.3),
        nose_length: dev(p.nose, a.nose, 0.12),
        mouth_height: dev(p.mouth, a.mouth, 0.08),
        mouth_width: dev(p.mouth_width, a.mouth_width, 0.15),
    }
}

// ------------------------------------------------------------------ colors

type Rgb = [f32; 3];

fn luma(c: &Rgb) -> f32 {
    0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]
}

fn dist(a: &Rgb, b: &Rgb) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Average of the pixels between two luminance quantiles (drops shadows, highlights,
/// stray background and lashes).
fn trimmed_mean(px: &mut [Rgb], lo: f32, hi: f32) -> Option<Rgb> {
    if px.len() < 12 {
        return None;
    }
    px.sort_by(|a, b| luma(a).total_cmp(&luma(b)));
    let n = px.len();
    let (i0, i1) = (((n as f32 * lo) as usize).min(n - 1), ((n as f32 * hi) as usize).clamp(1, n));
    let s = &px[i0..i1.max(i0 + 1)];
    let mut sum = [0.0f32; 3];
    for c in s {
        for k in 0..3 {
            sum[k] += c[k];
        }
    }
    Some(sum.map(|v| v / s.len() as f32))
}

pub fn hex(c: Rgb) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]))
}

/// Webcam irises read as near-black; bring out their hue so the avatar's eyes have a color.
fn iris_color(c: Rgb) -> Rgb {
    let mean = (c[0] + c[1] + c[2]) / 3.0;
    let mut out = c.map(|v| mean + (v - mean) * 1.4);
    let max = out.iter().cloned().fold(0.0f32, f32::max);
    if max < 0.24 && max > 1e-3 {
        out = out.map(|v| v * 0.24 / max);
    }
    out.map(|v| v.clamp(0.0, 1.0))
}

/// Pixel access in face space, optionally limited to the person (segmentation mask).
struct Sampler<'a> {
    f: &'a Frame,
    mask: Option<&'a [u8]>,
    fs: FaceSpace,
}

impl Sampler<'_> {
    /// Pixels whose face-space position lies in `lo`..`hi` and passes `keep`. Returns the
    /// kept pixels and how many positions of the box were inside the frame (for coverage).
    fn pixels(&self, lo: Vec2, hi: Vec2, person_only: bool, keep: impl Fn(Vec2) -> bool) -> (Vec<Rgb>, usize) {
        let corners = [self.fs.to_px(lo), self.fs.to_px(hi), self.fs.to_px(Vec2::new(lo.x, hi.y)), self.fs.to_px(Vec2::new(hi.x, lo.y))];
        let Some((plo, phi)) = bounds(&corners) else { return (vec![], 0) };
        let (w, h) = (self.f.width as i32, self.f.height as i32);
        let (x0, y0) = (plo.x.floor().max(0.0) as i32, plo.y.floor().max(0.0) as i32);
        let (x1, y1) = (phi.x.ceil().min(w as f32 - 1.0) as i32, phi.y.ceil().min(h as f32 - 1.0) as i32);
        if x1 <= x0 || y1 <= y0 {
            return (vec![], 0);
        }
        // About 4000 samples at most.
        let step = (((x1 - x0) as f32 * (y1 - y0) as f32 / 4000.0).sqrt().floor() as i32).max(1);
        let mut out = Vec::new();
        let mut inside = 0;
        let mut y = y0;
        while y <= y1 {
            let mut x = x0;
            while x <= x1 {
                let u = self.fs.to_face(Vec2::new(x as f32 + 0.5, y as f32 + 0.5));
                if u.x >= lo.x && u.x <= hi.x && u.y >= lo.y && u.y <= hi.y {
                    inside += 1;
                    let i = (y * w + x) as usize;
                    let person = !person_only || self.mask.is_none_or(|m| m.get(i).is_some_and(|&v| v > 127));
                    if person && keep(u) {
                        let p = &self.f.data[i * 4..i * 4 + 3];
                        out.push([p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0]);
                    }
                }
                x += step;
            }
            y += step;
        }
        (out, inside)
    }

    fn polygon(&self, poly: &[Vec2], hole: Option<&[Vec2]>) -> Vec<Rgb> {
        let Some((lo, hi)) = bounds(poly) else { return vec![] };
        self.pixels(lo, hi, false, |u| point_in_polygon(u, poly) && !hole.is_some_and(|h| point_in_polygon(u, h))).0
    }

    /// Median color of a corner patch of the frame (the room, for frames without a mask).
    fn corner(&self, right: bool) -> Option<Rgb> {
        let (w, h) = (self.f.width as usize, self.f.height as usize);
        let s = (w.min(h) / 16).max(4);
        let x0 = if right { w - s } else { 0 };
        let mut px: Vec<Rgb> = Vec::new();
        for y in 0..s {
            for x in x0..x0 + s {
                let i = (y * w + x) * 4;
                let p = &self.f.data[i..i + 3];
                px.push([p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0]);
            }
        }
        trimmed_mean(&mut px, 0.3, 0.7)
    }
}

/// What the hair looked like in one frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct HairSample {
    /// The crown band was inside the frame.
    pub visible: bool,
    pub color: Option<Rgb>,
    /// Share of the crown band that is hair (0 = bald).
    pub cover: f32,
    /// Share of the bands beside the jaw that is hair.
    pub sides: f32,
    /// Share of the bands beside the neck, under the chin, that is hair.
    pub below: f32,
}

/// One frame's measurements.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub p: Proportions,
    pub skin: Rgb,
    pub lips: Option<Rgb>,
    pub iris: Option<Rgb>,
    pub brows: Option<Rgb>,
    pub hair: HairSample,
    pub shirt: Option<Rgb>,
    /// Luminance of the chin, the upper lip and the jaw sides relative to the cheeks (facial
    /// hair reads darker).
    pub chin_dark: f32,
    pub lip_dark: f32,
    pub jaw_dark: f32,
}

/// Measure one frontal frame. `mask` is the person mask (255 = person) at the frame's size.
pub fn sample_frame(f: &Frame, r: &FaceRegions, mask: Option<&[u8]>) -> Option<Sample> {
    let p = proportions(r)?;
    let fs = FaceSpace::of(r);
    let s = Sampler { f, mask, fs };
    let len = p.length;
    let oval = fs.map(&r.oval);

    // Cheeks: under the eyes, beside the nose.
    let (mut cheeks, _) = s.pixels(Vec2::new(-0.68, 0.3), Vec2::new(0.68, 0.6), false, |u| u.x.abs() > 0.32 && point_in_polygon(u, &oval));
    let skin = trimmed_mean(&mut cheeks, 0.3, 0.85)?;
    let skin_l = luma(&skin).max(0.02);

    let lips_outer = fs.map(&r.lips_outer);
    let lips_inner = fs.map(&r.lips_inner);
    let lips = trimmed_mean(&mut s.polygon(&lips_outer, Some(&lips_inner)), 0.15, 0.85);

    // Irises: the darker part of each eye opening, pulled in from lids and corners.
    let mut eye_px = Vec::new();
    for eye in [&r.eye_a, &r.eye_b] {
        let e = fs.map(eye);
        let c = centroid(&e);
        let inner: Vec<Vec2> = e.iter().map(|q| Vec2::new(c.x + (q.x - c.x) * 0.8, c.y + (q.y - c.y) * 0.65)).collect();
        eye_px.extend(s.polygon(&inner, None));
    }
    let iris = trimmed_mean(&mut eye_px, 0.05, 0.3).map(iris_color);

    // Brows: the darker half of a thin band along each brow line.
    let mut brow_px = Vec::new();
    for b in [&r.brow_a, &r.brow_b] {
        let line = fs.map(b);
        if let Some((lo, hi)) = bounds(&line) {
            let near = |u: Vec2| line.windows(2).any(|w| seg_dist(u, w[0], w[1]) < 0.07);
            brow_px.extend(s.pixels(lo - Vec2::new(0.05, 0.08), hi + Vec2::new(0.05, 0.08), false, near).0);
        }
    }
    let brows = trimmed_mean(&mut brow_px, 0.0, 0.5);

    // Hair: the crown band above the forehead. Pixels unlike skin (and, with no person mask,
    // unlike the room) count as hair.
    let room: Vec<Rgb> = if mask.is_none() { [false, true].iter().filter_map(|&right| s.corner(right)).collect() } else { vec![] };
    let hairlike = |c: &Rgb| dist(c, &skin) > 0.12 && room.iter().all(|bg| dist(c, bg) > 0.1);
    let (crown, crown_n) = s.pixels(Vec2::new(-0.6, -len * 1.0), Vec2::new(0.6, -len * 0.78), true, |_| true);
    let mut hair_px: Vec<Rgb> = crown.iter().filter(|c| hairlike(c)).copied().collect();
    let visible = crown_n > 40;
    let cover = if visible { hair_px.len() as f32 / crown_n as f32 } else { 0.0 };
    let hair_color = if crown_n > 40 && hair_px.len() > 30 { trimmed_mean(&mut hair_px, 0.2, 0.8) } else { None };
    let share = |lo: Vec2, hi: Vec2, color: &Rgb| -> f32 {
        let (px, n) = s.pixels(lo, hi, true, |u| !point_in_polygon(u, &oval));
        if n < 40 {
            return 0.0;
        }
        px.iter().filter(|c| hairlike(c) && dist(c, color) < 0.16).count() as f32 / n as f32
    };
    let side_x = p.width / 2.0;
    let (sides, below) = match &hair_color {
        Some(hc) => (
            (share(Vec2::new(-side_x - 0.55, len * 0.45), Vec2::new(-side_x - 0.08, len * 0.95), hc) + share(Vec2::new(side_x + 0.08, len * 0.45), Vec2::new(side_x + 0.55, len * 0.95), hc)) / 2.0,
            (share(Vec2::new(-side_x - 0.5, len * 1.12), Vec2::new(-side_x * 0.55, len * 1.45), hc) + share(Vec2::new(side_x * 0.55, len * 1.12), Vec2::new(side_x + 0.5, len * 1.45), hc)) / 2.0,
        ),
        None => (0.0, 0.0),
    };

    // Clothing: the chest under the neck (only with a person mask: without one the chest
    // band is as likely to be the room).
    let shirt = mask.and_then(|_| {
        let (mut chest, chest_n) = s.pixels(Vec2::new(-0.7, len + 1.0), Vec2::new(0.7, len + 1.5), true, |_| true);
        chest.retain(|c| dist(c, &skin) > 0.12);
        if chest_n > 60 && chest.len() * 2 > chest_n {
            trimmed_mean(&mut chest, 0.25, 0.75)
        } else {
            None
        }
    });

    // Facial hair: chin (below the lip crease), upper lip, jaw sides.
    let (lip_top, lip_bottom) = bounds(&lips_outer).map(|(lo, hi)| (lo.y, hi.y)).unwrap_or((p.mouth * len, p.mouth * len));
    let nose_y = p.nose * len;
    let rel = |px: &mut Vec<Rgb>| trimmed_mean(px, 0.2, 0.8).map(|c| luma(&c) / skin_l).unwrap_or(1.0);
    let in_face = |u: Vec2| point_in_polygon(u, &oval);
    let chin_dark = rel(&mut s.pixels(Vec2::new(-0.22, lip_bottom + 0.45 * (len - lip_bottom)), Vec2::new(0.22, lip_bottom + 0.8 * (len - lip_bottom)), false, in_face).0);
    let lip_dark = rel(&mut s.pixels(Vec2::new(-0.28, nose_y + 0.45 * (lip_top - nose_y)), Vec2::new(0.28, nose_y + 0.85 * (lip_top - nose_y)), false, in_face).0);
    let jaw_dark = rel(&mut s.pixels(Vec2::new(-side_x, len * 0.62), Vec2::new(side_x, len * 0.86), false, |u| u.x.abs() > 0.5 && in_face(u)).0);

    Some(Sample { p, skin, lips, iris, brows, hair: HairSample { visible, color: hair_color, cover, sides, below }, shirt, chin_dark, lip_dark, jaw_dark })
}

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = (((p.x - a.x) * ab.x + (p.y - a.y) * ab.y) / (ab.x * ab.x + ab.y * ab.y).max(1e-6)).clamp(0.0, 1.0);
    p.dist(a + ab * t)
}

// ------------------------------------------------------------------ avatar

fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn median_color(cs: impl Iterator<Item = Rgb>) -> Option<Rgb> {
    let v: Vec<Rgb> = cs.collect();
    (!v.is_empty()).then(|| [0, 1, 2].map(|k| median(v.iter().map(|c| c[k]).collect())))
}

/// The result of a face scan: an unsaved avatar for the editor.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceScan {
    pub avatar: Avatar,
    /// Frames the avatar was built from.
    pub frames: usize,
    /// Things the scan could not tell, for the user to check.
    pub notes: Vec<String>,
}

/// Build the avatar from a scan's samples (at least one).
pub fn build(samples: &[Sample]) -> Option<FaceScan> {
    if samples.is_empty() {
        return None;
    }
    let med = |f: fn(&Sample) -> f32| median(samples.iter().map(f).collect());
    let p = Proportions {
        width: med(|s| s.p.width),
        length: med(|s| s.p.length),
        jaw: med(|s| s.p.jaw),
        chin: med(|s| s.p.chin),
        nose: med(|s| s.p.nose),
        mouth: med(|s| s.p.mouth),
        mouth_width: med(|s| s.p.mouth_width),
        eye_width: med(|s| s.p.eye_width),
        brow: med(|s| s.p.brow),
    };
    log::info!("likeness: {} frames, proportions {p:?}", samples.len());
    let mut notes = Vec::new();
    let skin = median_color(samples.iter().map(|s| s.skin))?;
    let brows = median_color(samples.iter().filter_map(|s| s.brows));
    let hair_color = median_color(samples.iter().filter_map(|s| s.hair.color));
    let cover = med(|s| s.hair.cover);
    let sides = med(|s| s.hair.sides);
    let below = med(|s| s.hair.below);
    let seen_crown = samples.iter().filter(|s| s.hair.visible).count() * 2 >= samples.len();

    let hair = if !seen_crown {
        notes.push("Your hair was out of view, so the hair style is a guess.".to_string());
        HairStyle::Short
    } else if cover < 0.2 {
        HairStyle::Bald
    } else if cover < 0.45 {
        HairStyle::Buzz
    } else if sides > 0.35 && below > 0.3 {
        HairStyle::Long
    } else if sides > 0.3 {
        HairStyle::Bob
    } else {
        HairStyle::Short
    };
    // Brows are the most reliable hair color for short or no hair.
    let hair_rgb = match hair {
        HairStyle::Bald | HairStyle::Buzz => brows.or(hair_color),
        _ => hair_color.or(brows),
    }
    .unwrap_or([0.17, 0.1, 0.08]);

    let chin = med(|s| s.chin_dark);
    let lip = med(|s| s.lip_dark);
    let jaw = med(|s| s.jaw_dark);
    let facial_hair = if chin < 0.62 && jaw < 0.78 {
        FacialHair::Beard
    } else if lip < 0.62 && chin > 0.75 {
        FacialHair::Mustache
    } else if chin < 0.8 && lip < 0.8 && jaw < 0.9 {
        FacialHair::Stubble
    } else {
        FacialHair::None
    };

    let eye_size = (1.0 + 0.6 * (p.eye_width / AVERAGE.eye_width - 1.0)).clamp(0.85, 1.2);
    let d = Avatar::default();
    let avatar = Avatar {
        id: String::new(),
        name: "Me".into(),
        style: AvatarStyle::Realistic,
        species: Species::Human,
        build: Build::Neutral,
        skin: hex(skin),
        hair,
        hair_color: hex(hair_rgb),
        eyes: EyeStyle::Almond,
        eye_color: median_color(samples.iter().filter_map(|s| s.iris)).map(hex).unwrap_or_else(|| "#3b2414".into()),
        eye_size: (eye_size * 100.0).round() / 100.0,
        shape: shape_for(&p),
        lip_color: median_color(samples.iter().filter_map(|s| s.lips)).map(hex).unwrap_or(d.lip_color.clone()),
        glasses: Glasses::None,
        facial_hair,
        earrings: false,
        outfit_color: median_color(samples.iter().filter_map(|s| s.shirt)).map(hex).unwrap_or(d.outfit_color.clone()),
        ..d
    }
    .sanitized();
    notes.push("Add glasses, headwear or a different hair style if they don't match.".to_string());
    Some(FaceScan { avatar, frames: samples.len(), notes })
}

// ------------------------------------------------------------------ scan

/// Why frames were skipped, to tell the user what to change.
#[derive(Debug, Default)]
struct Rejects {
    no_face: usize,
    turned: usize,
    mouth: usize,
    other: usize,
}

/// Frames to average, and how long to keep trying.
const WANTED: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(5);

/// Watch the camera and build an avatar from the face in it.
pub fn scan(slot: &FrameSlot, kind: TrackingEngine) -> AppResult<FaceScan> {
    let mut engine = super::detection::create_engine(kind).map_err(AppError::msg)?;
    let mesh = engine.name().contains("MediaPipe");
    let mut fx = crate::camera_fx::supported().then(crate::camera_fx::FxProcessor::new);
    let mut samples = Vec::new();
    let mut rejects = Rejects::default();
    let start = Instant::now();
    let mut last_seq = u64::MAX;
    while samples.len() < WANTED && start.elapsed() < TIMEOUT {
        let seq = slot.seq();
        let Some(f) = slot.latest().filter(|_| seq != last_seq) else {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        last_seq = seq;
        let Some(obs) = engine.detect(&f) else {
            rejects.no_face += 1;
            continue;
        };
        let r = &obs.regions;
        // FaceMesh reads a level face ~0.1 rad nose-down (see tracking::DEFAULT_MESH_PITCH).
        let a = obs.angles.map(|a| HeadAngles { pitch: a.pitch - if mesh { 0.1 } else { 0.0 }, ..a }).unwrap_or_else(|| estimate_angles_2d(r, 0.55));
        if a.yaw.abs() > 0.22 || a.pitch.abs() > 0.25 || a.roll.abs() > 0.35 {
            rejects.turned += 1;
            continue;
        }
        if mouth_gap(r) > 0.12 {
            rejects.mouth += 1;
            continue;
        }
        let mask = fx.as_mut().and_then(|fx| fx.person_mask(&f));
        match sample_frame(&f, r, mask.as_deref()) {
            Some(s) => samples.push(s),
            None => rejects.other += 1,
        }
    }
    log::info!("likeness: {} samples in {:.1} s ({rejects:?})", samples.len(), start.elapsed().as_secs_f32());
    if samples.len() < 3 {
        let why = if last_seq == u64::MAX {
            "The camera isn't sending pictures. Turn the camera preview on and try again."
        } else if rejects.turned >= rejects.no_face.max(rejects.mouth).max(rejects.other) && rejects.turned > 0 {
            "Look straight at the camera, keep your head level, and try again."
        } else if rejects.mouth >= rejects.no_face.max(rejects.other) && rejects.mouth > 0 {
            "Keep your mouth closed and your face relaxed while scanning, then try again."
        } else {
            "Couldn't find your face clearly. Face the camera in good, even light and try again."
        };
        return Err(AppError::msg(why));
    }
    build(&samples).ok_or_else(|| AppError::msg("Couldn't build an avatar from the scan."))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frontal face with average proportions (eyes 100 px apart), plus a painted frame:
    /// background, hair cap, skin oval, brows, irises and lips in known colors.
    fn face() -> FaceRegions {
        let (cx, ey) = (320.0f32, 240.0f32);
        let d = 100.0;
        let len = 1.85 * d;
        let ring = |c: Vec2, rx: f32, ry: f32, n: usize| -> Vec<Vec2> {
            (0..n).map(|i| {
                let t = i as f32 / n as f32 * std::f32::consts::TAU;
                c + Vec2::new(rx * t.cos(), ry * t.sin())
            })
            .collect()
        };
        // Oval: wide at the cheeks, tapering to the chin.
        let oval: Vec<Vec2> = (0..36)
            .map(|i| {
                let t = i as f32 / 36.0 * std::f32::consts::TAU;
                let (s, c) = t.sin_cos();
                let y = if s > 0.0 { ey + s * len } else { ey + s * 1.1 * d };
                let taper = if s > 0.0 { 1.0 - 0.55 * s.powi(3) } else { 1.0 };
                Vec2::new(cx + c * 1.1 * d * taper, y)
            })
            .collect();
        let brow = |x: f32| (0..5).map(|i| Vec2::new(x - 24.0 + 12.0 * i as f32, ey - 33.0)).collect();
        FaceRegions {
            oval,
            eye_a: ring(Vec2::new(cx - 50.0, ey), 25.0, 9.0, 16),
            eye_b: ring(Vec2::new(cx + 50.0, ey), 25.0, 9.0, 16),
            pupil_a: None,
            pupil_b: None,
            brow_a: brow(cx - 50.0),
            brow_b: brow(cx + 50.0),
            lips_outer: ring(Vec2::new(cx, ey + 0.6 * len), 41.0, 12.0, 20),
            lips_inner: ring(Vec2::new(cx, ey + 0.6 * len), 35.0, 1.0, 20),
            nose_tip: Vec2::new(cx, ey + 0.36 * len),
            nose_bridge: Vec2::new(cx, ey),
            forehead: Vec2::new(cx, ey - 1.1 * d),
            chin: Vec2::new(cx, ey + len),
        }
    }

    const SKIN: [u8; 3] = [200, 150, 120];
    const HAIR: [u8; 3] = [60, 40, 30];
    const LIPS: [u8; 3] = [170, 80, 80];
    const ROOM: [u8; 3] = [90, 160, 220];
    const IRIS: [u8; 3] = [40, 90, 60];

    fn paint(r: &FaceRegions, beard: bool) -> Frame {
        let (w, h) = (640u32, 720u32);
        let mut data = vec![0u8; (w * h * 4) as usize];
        let len = r.chin.y - 240.0;
        for y in 0..h {
            for x in 0..w {
                let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let crown = (p - Vec2::new(320.0, 240.0 - 0.55 * len)).len() < 0.75 * len && p.y < 200.0;
                let mut c = if point_in_polygon(p, &r.oval) { SKIN } else if crown { HAIR } else { ROOM };
                if beard && point_in_polygon(p, &r.oval) && p.y > r.nose_tip.y + 25.0 && !point_in_polygon(p, &r.lips_outer) {
                    c = HAIR;
                }
                for b in [&r.brow_a, &r.brow_b] {
                    if b.windows(2).any(|s| seg_dist(p, s[0], s[1]) < 4.0) {
                        c = HAIR;
                    }
                }
                for e in [&r.eye_a, &r.eye_b] {
                    if point_in_polygon(p, e) {
                        c = if (p - centroid(e)).len() < 9.0 { IRIS } else { [235, 235, 235] };
                    }
                }
                if point_in_polygon(p, &r.lips_outer) && !point_in_polygon(p, &r.lips_inner) {
                    c = LIPS;
                }
                let i = ((y * w + x) * 4) as usize;
                data[i..i + 4].copy_from_slice(&[c[2], c[1], c[0], 255]);
            }
        }
        Frame::new(w, h, data)
    }

    fn close(c: Rgb, want: [u8; 3]) -> bool {
        dist(&c, &want.map(|v| v as f32 / 255.0)) < 0.06
    }

    #[test]
    fn average_face_measures_average() {
        let p = proportions(&face()).expect("proportions");
        assert!((p.length - 1.85).abs() < 0.02, "{p:?}");
        assert!((p.nose - 0.36).abs() < 0.01 && (p.mouth - 0.6).abs() < 0.01, "{p:?}");
        assert!((p.mouth_width - 0.82).abs() < 0.02 && (p.eye_width - 0.5).abs() < 0.02, "{p:?}");
        let s = shape_for(&Proportions { width: AVERAGE.width, jaw: AVERAGE.jaw, chin: AVERAGE.chin, ..p });
        for v in [s.length, s.nose_length, s.mouth_height, s.mouth_width, s.width] {
            assert!(v.abs() < 0.15, "average face should give a near-neutral shape: {s:?}");
        }
    }

    #[test]
    fn proportions_ignore_roll_and_scale() {
        let base = proportions(&face()).unwrap();
        let mut r = face();
        let c = Vec2::new(320.0, 300.0);
        let pts: Vec<Vec2> = r.points().iter().map(|p| c + (*p - c).rotate(0.3) * 1.7).collect();
        r.set_points(&pts);
        let q = proportions(&r).unwrap();
        for (a, b) in [(base.width, q.width), (base.length, q.length), (base.jaw, q.jaw), (base.mouth, q.mouth), (base.brow, q.brow)] {
            assert!((a - b).abs() < 0.03, "{base:?} vs {q:?}");
        }
    }

    #[test]
    fn longer_face_moves_the_sliders() {
        let mut r = face();
        let pts: Vec<Vec2> = r.points().iter().map(|p| Vec2::new(p.x, 240.0 + (p.y - 240.0) * 1.12)).collect();
        r.set_points(&pts);
        // Eyes stay 100 px apart, the whole lower face is 12 % longer.
        let s = shape_for(&proportions(&r).unwrap());
        assert!(s.length > 0.9, "{s:?}");
        assert!(s.nose_length.abs() < 0.15 && s.mouth_height.abs() < 0.15, "relative positions unchanged: {s:?}");
    }

    #[test]
    fn samples_colors_hair_and_beard() {
        let r = face();
        let s = sample_frame(&paint(&r, false), &r, None).expect("sample");
        assert!(close(s.skin, SKIN), "skin {:?}", s.skin);
        assert!(close(s.lips.unwrap(), LIPS), "lips {:?}", s.lips);
        assert!(close(s.hair.color.unwrap(), HAIR), "hair {:?}", s.hair);
        assert!(s.hair.cover > 0.6, "{:?}", s.hair);
        assert!(close(s.brows.unwrap(), HAIR), "brows {:?}", s.brows);
        let iris = s.iris.unwrap();
        assert!(iris[1] > iris[0] && iris[1] > iris[2], "green iris keeps its hue: {iris:?}");
        assert!(s.chin_dark > 0.9 && s.lip_dark > 0.9, "clean shaven {s:?}");
        let scan = build(&[s, s, s]).unwrap();
        let a = &scan.avatar;
        assert_eq!((a.species, a.style, a.facial_hair), (Species::Human, AvatarStyle::Realistic, FacialHair::None));
        assert_eq!(a.skin, hex(SKIN.map(|v| v as f32 / 255.0)));
        assert_eq!(a.hair, HairStyle::Short);
        assert_eq!(a.id, "", "unsaved: the editor saves it as a new avatar");

        let b = sample_frame(&paint(&r, true), &r, None).unwrap();
        assert!(b.chin_dark < 0.5 && b.jaw_dark < 0.6, "{b:?}");
        assert_eq!(build(&[b, b, b]).unwrap().avatar.facial_hair, FacialHair::Beard);
    }

    #[test]
    fn bald_head_against_the_room() {
        let r = face();
        let mut f = paint(&r, false);
        // Paint the crown as skin: a bald head.
        for px in f.data.chunks_exact_mut(4) {
            if px[..3] == [HAIR[2], HAIR[1], HAIR[0]] {
                px[..3].copy_from_slice(&[SKIN[2], SKIN[1], SKIN[0]]);
            }
        }
        let s = sample_frame(&f, &r, None).unwrap();
        assert!(s.hair.cover < 0.1, "{:?}", s.hair);
        assert_eq!(build(&[s, s, s]).unwrap().avatar.hair, HairStyle::Bald);
    }
}
