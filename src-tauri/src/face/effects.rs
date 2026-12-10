//! Face-aware effects on the camera picture, and the animated expression overlays.
//!
//! * Anime eyes: a local magnifying warp centered on each tracked eye, plus a catchlight.
//! * Smooth skin: frequency-separation smoothing inside the face oval, with the eyes, brows
//!   and mouth cut out and strong edges protected, so pores soften but features stay sharp.
//! * Cartoon shading: edge-preserving (bilateral) color flattening at quarter resolution
//!   with soft-quantized ("cel") luminance from the half-resolution picture.
//! * Stylized outlines: Sobel edges on the half-resolution luminance, drawn as ink.
//! * Enhance: face-weighted exposure, vibrance and a gentle contrast curve.
//! * Face lighting: a soft key light that follows the face, darkening the surroundings.
//!
//! The full-resolution passes are split over a few threads by rows.

use super::detection::FaceRegions;
use super::expression::{Expression, Mood};
use super::{bounds, centroid, smoothstep, Vec2};
use tiny_skia::{BlendMode, Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapMut, Stroke, Transform};

/// Effect strengths, 0..1 (0 = off).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EffectParams {
    pub anime_eyes: f32,
    pub cartoon: f32,
    pub smooth_skin: f32,
    pub enhance: f32,
    pub lighting: f32,
    pub outlines: f32,
}

impl EffectParams {
    pub fn any(&self) -> bool {
        [self.anime_eyes, self.cartoon, self.smooth_skin, self.enhance, self.lighting, self.outlines].iter().any(|v| *v > 0.01)
    }
}

#[derive(Default)]
pub struct EffectsProcessor {
    half: Vec<u8>,
    half_luma: Vec<u8>,
    edges: Vec<u8>,
    quarter: Vec<u8>,
    tmp: Vec<u8>,
    patch: Vec<u8>,
    region: Vec<u8>,
}

#[inline]
fn luma8(b: u8, g: u8, r: u8) -> f32 {
    (0.114 * b as f32 + 0.587 * g as f32 + 0.299 * r as f32) * (1.0 / 255.0)
}

/// Run `f(y, row)` over every row of a BGRA image, split across threads.
fn par_rows(data: &mut [u8], w: usize, h: usize, f: impl Fn(usize, &mut [u8]) + Sync) {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 4);
    let row = w * 4;
    if threads == 1 || h < 64 {
        for (y, r) in data.chunks_exact_mut(row).enumerate().take(h) {
            f(y, r);
        }
        return;
    }
    let band = h.div_ceil(threads);
    std::thread::scope(|s| {
        for (i, chunk) in data[..row * h].chunks_mut(band * row).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (j, r) in chunk.chunks_exact_mut(row).enumerate() {
                    f(i * band + j, r);
                }
            });
        }
    });
}

/// Block-average downsample of a BGRA (`ch` = 4) or gray (`ch` = 1) image by `k`.
fn downsample(src: &[u8], w: usize, h: usize, ch: usize, k: usize, dst: &mut Vec<u8>) -> (usize, usize) {
    let (sw, sh) = ((w / k).max(1), (h / k).max(1));
    dst.resize(sw * sh * ch, 0);
    let n = (k * k) as u32;
    for sy in 0..sh {
        for sx in 0..sw {
            let mut acc = [0u32; 4];
            for dy in 0..k {
                let row = (sy * k + dy).min(h - 1) * w;
                for dx in 0..k {
                    let i = (row + (sx * k + dx).min(w - 1)) * ch;
                    for c in 0..ch {
                        acc[c] += src[i + c] as u32;
                    }
                }
            }
            let o = (sy * sw + sx) * ch;
            for c in 0..ch {
                dst[o + c] = (acc[c] / n) as u8;
            }
        }
    }
    (sw, sh)
}

/// Separable box blur (radius `r`) of an image with `ch` channels; edges clamp.
pub(super) fn box_blur(img: &mut [u8], tmp: &mut Vec<u8>, w: usize, h: usize, ch: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    tmp.resize(img.len(), 0);
    let n = (2 * r + 1) as u32;
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 4];
            for k in 0..=2 * r {
                let xx = (x + k).saturating_sub(r).min(w - 1);
                let i = (y * w + xx) * ch;
                for c in 0..ch {
                    acc[c] += img[i + c] as u32;
                }
            }
            let o = (y * w + x) * ch;
            for c in 0..ch {
                tmp[o + c] = (acc[c] / n) as u8;
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 4];
            for k in 0..=2 * r {
                let yy = (y + k).saturating_sub(r).min(h - 1);
                let i = (yy * w + x) * ch;
                for c in 0..ch {
                    acc[c] += tmp[i + c] as u32;
                }
            }
            let o = (y * w + x) * ch;
            for c in 0..ch {
                img[o + c] = (acc[c] / n) as u8;
            }
        }
    }
}

/// Bilinear sample (pixel-center aligned) of a small image at full-resolution position
/// (`x`, `y`), where one small pixel covers `k` full pixels.
#[inline]
fn sample(img: &[u8], sw: usize, sh: usize, ch: usize, k: f32, x: f32, y: f32, out: &mut [f32; 4]) {
    let fx = ((x + 0.5) / k - 0.5).clamp(0.0, (sw - 1) as f32);
    let fy = ((y + 0.5) / k - 0.5).clamp(0.0, (sh - 1) as f32);
    let (x0, y0) = (fx as usize, fy as usize);
    let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let (a, b, c, d) = ((y0 * sw + x0) * ch, (y0 * sw + x1) * ch, (y1 * sw + x0) * ch, (y1 * sw + x1) * ch);
    for i in 0..ch {
        let top = img[a + i] as f32 + (img[b + i] as f32 - img[a + i] as f32) * tx;
        let bot = img[c + i] as f32 + (img[d + i] as f32 - img[c + i] as f32) * tx;
        out[i] = top + (bot - top) * ty;
    }
}

/// Edge-preserving smoothing (5×5 bilateral) of a small BGRA image.
fn bilateral(img: &mut [u8], tmp: &mut Vec<u8>, w: usize, h: usize, sigma: f32) {
    tmp.resize(img.len(), 0);
    let lut: Vec<f32> = (0..=765).map(|d| (-((d as f32 / sigma).powi(2))).exp()).collect();
    let spatial: [[f32; 5]; 5] = std::array::from_fn(|dy| std::array::from_fn(|dx| (-(((dx as f32 - 2.0).powi(2) + (dy as f32 - 2.0).powi(2)) / 4.5)).exp()));
    for y in 0..h {
        for x in 0..w {
            let ci = (y * w + x) * 4;
            let (cb, cg, cr) = (img[ci] as i32, img[ci + 1] as i32, img[ci + 2] as i32);
            let (mut sb, mut sg, mut sr, mut sw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for (dy, srow) in spatial.iter().enumerate() {
                let yy = (y + dy).saturating_sub(2).min(h - 1);
                for (dx, sp) in srow.iter().enumerate() {
                    let xx = (x + dx).saturating_sub(2).min(w - 1);
                    let i = (yy * w + xx) * 4;
                    let (b, g, r) = (img[i] as i32, img[i + 1] as i32, img[i + 2] as i32);
                    let d = ((b - cb).abs() + (g - cg).abs() + (r - cr).abs()) as usize;
                    let wgt = sp * lut[d];
                    sb += wgt * b as f32;
                    sg += wgt * g as f32;
                    sr += wgt * r as f32;
                    sw += wgt;
                }
            }
            tmp[ci] = (sb / sw) as u8;
            tmp[ci + 1] = (sg / sw) as u8;
            tmp[ci + 2] = (sr / sw) as u8;
            tmp[ci + 3] = 255;
        }
    }
    img.copy_from_slice(tmp);
}

/// Snap luminance to `n` bands with soft transitions.
#[inline]
fn cel(l: f32, n: f32) -> f32 {
    let x = l * n;
    let i = x.floor();
    (i + smoothstep(0.38, 0.62, x - i)) / n
}

impl EffectsProcessor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply the effects in place to a BGRA frame. `face` enables the face-aware effects
    /// (anime eyes, smooth skin, and face-weighted light); the rest work without it.
    pub fn apply(&mut self, data: &mut [u8], w: u32, h: u32, p: &EffectParams, face: Option<&FaceRegions>) {
        let (w, h) = (w as usize, h as usize);
        if w < 8 || h < 8 || data.len() < w * h * 4 {
            return;
        }
        if let Some(r) = face {
            if p.anime_eyes > 0.01 {
                self.anime_eyes(data, w, h, r, p.anime_eyes);
            }
            if p.smooth_skin > 0.01 {
                self.smooth_skin(data, w, h, r, p.smooth_skin);
            }
        }
        if p.cartoon > 0.01 || p.outlines > 0.01 {
            self.cartoon(data, w, h, p.cartoon, p.outlines);
        }
        if p.enhance > 0.01 {
            enhance(data, w, h, face, p.enhance);
        }
        if p.lighting > 0.01 {
            lighting(data, w, h, face, p.lighting);
        }
    }

    fn anime_eyes(&mut self, data: &mut [u8], w: usize, h: usize, r: &FaceRegions, s: f32) {
        for (eye, pupil) in [(&r.eye_a, r.pupil_a), (&r.eye_b, r.pupil_b)] {
            let Some((lo, hi)) = bounds(eye) else { continue };
            let c = centroid(eye);
            let ew = (hi.x - lo.x).max(hi.y - lo.y);
            if ew < 4.0 {
                continue;
            }
            let radius = ew * 1.05;
            let k = 0.32 * s;
            self.bulge(data, w, h, c, radius, k);
            // Catchlight on open eyes.
            let open = (hi.y - lo.y) / (hi.x - lo.x).max(1.0);
            if let Some(pp) = pupil.filter(|_| open > 0.2) {
                let d = pp - c;
                let t = (d.len() / radius).min(1.0);
                let f = 1.0 - k * (1.0 - t * t).powi(2);
                let pp = c + d * (1.0 / f.max(0.3));
                let hl = pp + Vec2::new(-0.13, -0.12) * ew;
                soft_dot(data, w, h, hl, ew * 0.075, [255.0, 255.0, 255.0], 0.85 * s);
            }
        }
    }

    /// Magnify around `c`: pixels at distance d < radius sample from c + (p - c)·f(d).
    fn bulge(&mut self, data: &mut [u8], w: usize, h: usize, c: Vec2, radius: f32, k: f32) {
        let x0 = (c.x - radius).floor().max(0.0) as usize;
        let y0 = (c.y - radius).floor().max(0.0) as usize;
        let x1 = ((c.x + radius).ceil() as usize).min(w - 1);
        let y1 = ((c.y + radius).ceil() as usize).min(h - 1);
        if x1 <= x0 + 1 || y1 <= y0 + 1 {
            return;
        }
        let (pw, ph) = (x1 - x0 + 1, y1 - y0 + 1);
        self.patch.clear();
        for y in y0..=y1 {
            self.patch.extend_from_slice(&data[(y * w + x0) * 4..(y * w + x1 + 1) * 4]);
        }
        let mut px = [0f32; 4];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - c;
                let t = d.len() / radius;
                if t >= 1.0 {
                    continue;
                }
                let f = 1.0 - k * (1.0 - t * t).powi(2);
                let s = c + d * f;
                sample(&self.patch, pw, ph, 4, 1.0, s.x - x0 as f32, s.y - y0 as f32, &mut px);
                let i = (y * w + x) * 4;
                data[i] = px[0] as u8;
                data[i + 1] = px[1] as u8;
                data[i + 2] = px[2] as u8;
            }
        }
    }

    fn smooth_skin(&mut self, data: &mut [u8], w: usize, h: usize, r: &FaceRegions, s: f32) {
        let Some((lo, hi)) = bounds(&r.oval) else { return };
        let pad = (hi.x - lo.x) * 0.05;
        let x0 = (lo.x - pad).floor().max(0.0) as usize;
        let y0 = (lo.y - pad).floor().max(0.0) as usize;
        let x1 = ((hi.x + pad).ceil() as usize).min(w - 1);
        let y1 = ((hi.y + pad).ceil() as usize).min(h - 1);
        if x1 < x0 + 16 || y1 < y0 + 16 {
            return;
        }
        let (rw, rh) = (x1 - x0 + 1, y1 - y0 + 1);
        let k = if rw > 200 { 4 } else { 2 };
        // Skin mask at 1/k resolution: the oval, minus eyes, brows and lips.
        let (mw, mh) = (rw / k + 1, rh / k + 1);
        let Some(mut pm) = Pixmap::new(mw as u32, mh as u32) else { return };
        let tf = Transform::from_row(1.0 / k as f32, 0.0, 0.0, 1.0 / k as f32, -(x0 as f32) / k as f32, -(y0 as f32) / k as f32);
        let mut white = Paint::default();
        white.set_color(Color::WHITE);
        white.anti_alias = true;
        let mut clear = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Default::default() };
        clear.set_color(Color::BLACK);
        // Shrink the oval a little toward the center: the jaw line and hairline stay crisp.
        let oc = centroid(&r.oval);
        let oval: Vec<Vec2> = r.oval.iter().map(|p| oc + (*p - oc) * 0.94).collect();
        if let Some(path) = poly_path(&oval) {
            pm.fill_path(&path, &white, FillRule::Winding, tf, None);
        }
        let grow = |pts: &[Vec2], k: f32| -> Vec<Vec2> {
            let c = centroid(pts);
            pts.iter().map(|p| c + (*p - c) * k).collect()
        };
        let ed = r.eye_distance();
        let mut holes = vec![grow(&r.eye_a, 1.6), grow(&r.eye_b, 1.6), grow(&r.lips_outer, 1.12)];
        for brow in [&r.brow_a, &r.brow_b] {
            if brow.len() >= 2 {
                let mut band: Vec<Vec2> = brow.iter().map(|p| *p + Vec2::new(0.0, -0.07 * ed)).collect();
                band.extend(brow.iter().rev().map(|p| *p + Vec2::new(0.0, 0.07 * ed)));
                holes.push(band);
            }
        }
        for hole in &holes {
            if let Some(path) = poly_path(hole) {
                pm.fill_path(&path, &clear, FillRule::Winding, tf, None);
            }
        }
        let mut mask: Vec<u8> = pm.data().chunks_exact(4).map(|px| px[3]).collect();
        box_blur(&mut mask, &mut self.tmp, mw, mh, 1, 1);
        // The blurred skin (low frequencies) at 1/k resolution.
        self.region.clear();
        for y in y0..=y1 {
            self.region.extend_from_slice(&data[(y * w + x0) * 4..(y * w + x1 + 1) * 4]);
        }
        let region = std::mem::take(&mut self.region);
        let mut small = std::mem::take(&mut self.quarter);
        let (sw, sh) = downsample(&region, rw, rh, 4, k, &mut small);
        box_blur(&mut small, &mut self.tmp, sw, sh, 4, if k == 4 { 1 } else { 2 });
        let (mut b, mut m) = ([0f32; 4], [0f32; 4]);
        let kf = k as f32;
        for y in 0..rh {
            for x in 0..rw {
                sample(&mask, mw, mh, 1, kf, x as f32, y as f32, &mut m);
                let wm = m[0] / 255.0 * s;
                if wm < 0.01 {
                    continue;
                }
                sample(&small, sw, sh, 4, kf, x as f32, y as f32, &mut b);
                let i = ((y + y0) * w + x + x0) * 4;
                let (ob, og, or) = (data[i] as f32, data[i + 1] as f32, data[i + 2] as f32);
                let diff = ((ob - b[0]).abs() + (og - b[1]).abs() + (or - b[2]).abs()) / 765.0;
                let guard = 1.0 - smoothstep(0.035, 0.12, diff);
                let wgt = wm * guard * 0.9;
                let lift = 4.0 * wm;
                data[i] = (ob + (b[0] - ob) * wgt + lift).min(255.0) as u8;
                data[i + 1] = (og + (b[1] - og) * wgt + lift).min(255.0) as u8;
                data[i + 2] = (or + (b[2] - or) * wgt + lift).min(255.0) as u8;
            }
        }
        self.region = region;
        self.quarter = small;
    }

    fn cartoon(&mut self, data: &mut [u8], w: usize, h: usize, s: f32, outline: f32) {
        // Half resolution: detail luminance and edges.
        let mut half = std::mem::take(&mut self.half);
        let (hw, hh) = downsample(data, w, h, 4, 2, &mut half);
        self.half_luma.resize(hw * hh, 0);
        for (l, px) in self.half_luma.iter_mut().zip(half.chunks_exact(4)) {
            *l = (luma8(px[0], px[1], px[2]) * 255.0) as u8;
        }
        box_blur(&mut self.half_luma, &mut self.tmp, hw, hh, 1, 1);
        if outline > 0.01 {
            sobel(&self.half_luma, hw, hh, &mut self.edges);
        }
        // Quarter resolution: flat color regions.
        let mut quarter = std::mem::take(&mut self.quarter);
        let (qw, qh) = downsample(&half, hw, hh, 4, 2, &mut quarter);
        if s > 0.01 {
            bilateral(&mut quarter, &mut self.tmp, qw, qh, 60.0);
            bilateral(&mut quarter, &mut self.tmp, qw, qh, 40.0);
        }
        let levels = 6.0 - 2.0 * s;
        let (hl, edges, q) = (&self.half_luma, &self.edges, &quarter);
        par_rows(data, w, h, |y, row| {
            let (mut c, mut l, mut e) = ([0f32; 4], [0f32; 4], [0f32; 4]);
            let fy = y as f32;
            for x in 0..w {
                let i = x * 4;
                let fx = x as f32;
                let (ob, og, or) = (row[i] as f32, row[i + 1] as f32, row[i + 2] as f32);
                let (mut nb, mut ng, mut nr) = (ob, og, or);
                if s > 0.01 {
                    sample(q, qw, qh, 4, 4.0, fx, fy, &mut c);
                    sample(hl, hw, hh, 1, 2.0, fx, fy, &mut l);
                    let lc = (0.114 * c[0] + 0.587 * c[1] + 0.299 * c[2]) / 255.0;
                    let ld = l[0] / 255.0;
                    let base = 0.35 * lc + 0.65 * ld;
                    let target = base + (cel(base, levels) - base) * 0.8;
                    let gain = target / lc.max(0.02);
                    let (cb, cg, cr) = (c[0] * gain, c[1] * gain, c[2] * gain);
                    // A little extra saturation, like painted color.
                    let lum = 0.114 * cb + 0.587 * cg + 0.299 * cr;
                    let sat = 1.0 + 0.3 * s;
                    let (cb, cg, cr) = (lum + (cb - lum) * sat, lum + (cg - lum) * sat, lum + (cr - lum) * sat);
                    nb = ob + (cb - ob) * s;
                    ng = og + (cg - og) * s;
                    nr = or + (cr - or) * s;
                }
                if outline > 0.01 {
                    sample(edges, hw, hh, 1, 2.0, fx, fy, &mut e);
                    let ink = 1.0 - smoothstep(0.25, 0.7, e[0] / 255.0) * 0.85 * outline;
                    nb *= ink;
                    ng *= ink;
                    nr *= ink;
                }
                row[i] = nb.clamp(0.0, 255.0) as u8;
                row[i + 1] = ng.clamp(0.0, 255.0) as u8;
                row[i + 2] = nr.clamp(0.0, 255.0) as u8;
            }
        });
        self.half = half;
        self.quarter = quarter;
    }
}

/// Sobel gradient magnitude of a gray image (0..255, saturating).
fn sobel(l: &[u8], w: usize, h: usize, out: &mut Vec<u8>) {
    out.resize(w * h, 0);
    let at = |x: usize, y: usize| l[y * w + x] as i32;
    for y in 0..h {
        let (ya, yb) = (y.saturating_sub(1), (y + 1).min(h - 1));
        for x in 0..w {
            let (xa, xb) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let gx = at(xb, ya) + 2 * at(xb, y) + at(xb, yb) - at(xa, ya) - 2 * at(xa, y) - at(xa, yb);
            let gy = at(xa, yb) + 2 * at(x, yb) + at(xb, yb) - at(xa, ya) - 2 * at(x, ya) - at(xb, ya);
            let m = ((gx * gx + gy * gy) as f32).sqrt() * 0.5;
            out[y * w + x] = m.min(255.0) as u8;
        }
    }
}

fn poly_path(pts: &[Vec2]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let first = pts.first()?;
    pb.move_to(first.x, first.y);
    for p in &pts[1..] {
        pb.line_to(p.x, p.y);
    }
    pb.close();
    pb.finish()
}

/// Additive-ish soft round highlight.
fn soft_dot(data: &mut [u8], w: usize, h: usize, c: Vec2, r: f32, bgr: [f32; 3], alpha: f32) {
    let x0 = (c.x - r).floor().max(0.0) as usize;
    let y0 = (c.y - r).floor().max(0.0) as usize;
    let x1 = ((c.x + r).ceil().max(0.0) as usize).min(w - 1);
    let y1 = ((c.y + r).ceil().max(0.0) as usize).min(h - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = Vec2::new(x as f32 + 0.5, y as f32 + 0.5).dist(c) / r;
            let a = alpha * (1.0 - smoothstep(0.55, 1.0, d));
            if a <= 0.0 {
                continue;
            }
            let i = (y * w + x) * 4;
            for k in 0..3 {
                data[i + k] = (data[i + k] as f32 + (bgr[k] - data[i + k] as f32) * a) as u8;
            }
        }
    }
}

/// Face-weighted exposure, vibrance and contrast.
fn enhance(data: &mut [u8], w: usize, h: usize, face: Option<&FaceRegions>, s: f32) {
    // Exposure: bring the face to a pleasant brightness, fading out away from it.
    let (gain, center, rad2) = match face.and_then(|r| bounds(&r.oval).map(|b| (r, b))) {
        Some((r, (lo, hi))) => {
            let (mut sum, mut n) = (0.0f32, 0u32);
            let (x0, x1) = (lo.x.max(0.0) as usize, (hi.x as usize).min(w - 1));
            let (y0, y1) = (lo.y.max(0.0) as usize, (hi.y as usize).min(h - 1));
            for y in (y0..=y1).step_by(4) {
                for x in (x0..=x1).step_by(4) {
                    let i = (y * w + x) * 4;
                    sum += luma8(data[i], data[i + 1], data[i + 2]);
                    n += 1;
                }
            }
            let mean = if n > 0 { sum / n as f32 } else { 0.5 };
            let g = (0.55 / mean.max(0.05)).clamp(0.85, 1.5);
            (1.0 + (g - 1.0) * s, r.center(), (r.face_height() * 1.6).powi(2))
        }
        None => (1.0, Vec2::new(w as f32 / 2.0, h as f32 / 2.0), 1.0),
    };
    par_rows(data, w, h, |y, row| {
        let dy2 = (y as f32 - center.y).powi(2);
        for x in 0..w {
            let i = x * 4;
            let (b, g, r) = (row[i] as f32, row[i + 1] as f32, row[i + 2] as f32);
            let d2 = ((x as f32 - center.x).powi(2) + dy2) / rad2;
            let gg = 1.0 + (gain - 1.0) * (1.0 - smoothstep(0.3, 2.5, d2));
            let (b, g, r) = (b * gg, g * gg, r * gg);
            let l = 0.114 * b + 0.587 * g + 0.299 * r;
            let mx = b.max(g).max(r);
            let mn = b.min(g).min(r);
            let sat = (mx - mn) / 255.0;
            let vib = 1.0 + s * 0.45 * (1.0 - sat).max(0.0);
            let curve = |v: f32| {
                let x = (v / 255.0).clamp(0.0, 1.0);
                let sc = x * x * (3.0 - 2.0 * x);
                (x + (sc - x) * 0.28 * s) * 255.0
            };
            row[i] = curve(l + (b - l) * vib).clamp(0.0, 255.0) as u8;
            row[i + 1] = curve(l + (g - l) * vib).clamp(0.0, 255.0) as u8;
            row[i + 2] = curve(l + (r - l) * vib).clamp(0.0, 255.0) as u8;
        }
    });
}

/// A soft, slightly warm key light on the face; the surroundings fall off.
fn lighting(data: &mut [u8], w: usize, h: usize, face: Option<&FaceRegions>, s: f32) {
    let (c, rad) = match face {
        Some(r) => {
            let up = Vec2::new(0.0, -1.0).rotate(r.roll());
            (r.center() + up * (r.face_height() * 0.2), r.face_height() * 0.95)
        }
        None => (Vec2::new(w as f32 / 2.0, h as f32 * 0.4), h as f32 * 0.42),
    };
    let inv = 1.0 / (rad * rad);
    par_rows(data, w, h, |y, row| {
        let dy2 = (y as f32 - c.y).powi(2);
        for x in 0..w {
            let i = x * 4;
            let d2 = ((x as f32 - c.x).powi(2) + dy2) * inv;
            let key = 1.0 / (1.0 + d2 * d2 * 0.6);
            let k = 1.0 + s * (0.32 * key - 0.3 * (1.0 - key));
            let warm = s * key;
            row[i] = (row[i] as f32 * k + warm * 2.0).clamp(0.0, 255.0) as u8;
            row[i + 1] = (row[i + 1] as f32 * k + warm * 6.0).clamp(0.0, 255.0) as u8;
            row[i + 2] = (row[i + 2] as f32 * k + warm * 12.0).clamp(0.0, 255.0) as u8;
        }
    });
}

// ------------------------------------------------------------------ expression overlays

/// How overlay glyphs are drawn into the target.
#[derive(Debug, Clone, Copy, Default)]
pub struct OverlayOpts {
    /// The target is BGRA (camera frames) rather than RGBA (tiny-skia pixmaps).
    pub bgra: bool,
    /// The picture will be shown mirrored: draw glyphs pre-flipped so they read correctly,
    /// on the side that ends up on the viewer's right.
    pub mirror: bool,
}

fn rgba(o: OverlayOpts, r: f32, g: f32, b: f32, a: f32) -> Paint<'static> {
    let (r, b) = if o.bgra { (b, r) } else { (r, b) };
    let mut p = Paint::default();
    p.set_color(Color::from_rgba(r, g, b, a.clamp(0.0, 1.0)).unwrap_or(Color::BLACK));
    p.anti_alias = true;
    p
}

/// Draw the animated expression symbol for the current mood (sparkles when happy, "!" when
/// surprised, an anger mark, a sweat drop when sad, floating Z's when sleepy) around a head
/// centered at `c` with half-height `r`, whose "up" direction is `up` (unit).
pub fn draw_expression_overlay(pm: &mut PixmapMut, c: Vec2, r: f32, up: Vec2, e: &Expression, time: f32, o: OverlayOpts) {
    let alpha = smoothstep(0.3, 0.6, e.mood_strength);
    if alpha <= 0.0 || e.mood == Mood::Neutral || r < 4.0 {
        return;
    }
    let right = if o.mirror { up.perp() * -1.0 } else { up.perp() };
    let down = up * -1.0;
    // Glyph space: u to the viewer's right, v down, 1 unit = r.
    let at = |u: f32, v: f32| c + right * (u * r) + down * (v * r);
    let ink = rgba(o, 0.1, 0.08, 0.12, alpha);
    let line_w = (r * 0.035).max(1.5);
    let stroke = |w: f32| Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let poly = |pts: &[Vec2], close: bool| {
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].x, pts[0].y);
        for p in &pts[1..] {
            pb.line_to(p.x, p.y);
        }
        if close {
            pb.close();
        }
        pb.finish()
    };
    match e.mood {
        Mood::Neutral => {}
        Mood::Happy => {
            // Twinkling four-point sparkles.
            let gold = rgba(o, 1.0, 0.86, 0.3, alpha);
            let white = rgba(o, 1.0, 1.0, 0.95, alpha);
            for (i, (u, v, sz)) in [(1.05, -0.85, 0.2), (1.35, -0.35, 0.13), (-1.15, -0.7, 0.15)].into_iter().enumerate() {
                let tw = 0.65 + 0.35 * (time * 4.0 + i as f32 * 2.1).sin();
                let ctr = at(u, v);
                let sz = sz * tw;
                let star: Vec<Vec2> = (0..8).map(|k| {
                    let rr = if k % 2 == 0 { sz } else { sz * 0.28 };
                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                    ctr + right * (a.sin() * rr * r) + down * (-a.cos() * rr * r)
                })
                .collect();
                if let Some(path) = poly(&star, true) {
                    pm.fill_path(&path, &gold, FillRule::Winding, Transform::identity(), None);
                }
                if let Some(path) = PathBuilder::from_circle(ctr.x, ctr.y, sz * r * 0.18) {
                    pm.fill_path(&path, &white, FillRule::Winding, Transform::identity(), None);
                }
            }
        }
        Mood::Surprised => {
            let bounce = (time * 9.0).sin().abs() * 0.06;
            let base = |u: f32, v: f32| at(1.0 + u, -1.05 + v - bounce);
            let fill = rgba(o, 1.0, 0.85, 0.2, alpha);
            let bar = [base(-0.07, -0.42), base(0.07, -0.42), base(0.035, -0.08), base(-0.035, -0.08)];
            if let Some(path) = poly(&bar, true) {
                pm.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&path, &ink, &stroke(line_w), Transform::identity(), None);
            }
            let dot = base(0.0, 0.05);
            if let Some(path) = PathBuilder::from_circle(dot.x, dot.y, r * 0.055) {
                pm.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&path, &ink, &stroke(line_w), Transform::identity(), None);
            }
            // Burst lines.
            for k in 0..3 {
                let a = -0.9 + k as f32 * 0.45;
                let d = right * a.sin() + down * -a.cos();
                let p0 = base(-0.3, 0.0) + d * (r * 0.12);
                let p1 = base(-0.3, 0.0) + d * (r * 0.26);
                if let Some(path) = poly(&[p0, p1], false) {
                    pm.stroke_path(&path, &ink, &stroke(line_w), Transform::identity(), None);
                }
            }
        }
        Mood::Angry => {
            // The "cross-popping vein" mark: four bent bars around a center.
            let pulse = 1.0 + 0.12 * (time * 8.0).sin();
            let ctr = at(0.75, -0.75);
            let red = rgba(o, 0.9, 0.12, 0.18, alpha);
            let sz = 0.22 * pulse * r;
            for q in 0..4 {
                let a = q as f32 * std::f32::consts::FRAC_PI_2 + std::f32::consts::FRAC_PI_4;
                let d = right * a.cos() + down * a.sin();
                let n = d.perp();
                let mid = ctr + d * (sz * 0.55);
                let p0 = mid + n * (sz * 0.45) + d * (sz * 0.25);
                let p1 = mid;
                let p2 = mid - n * (sz * 0.45) + d * (sz * 0.25);
                if let Some(path) = poly(&[p0, p1, p2], false) {
                    pm.stroke_path(&path, &red, &stroke((r * 0.07).max(2.0)), Transform::identity(), None);
                }
            }
        }
        Mood::Sad => {
            // A sweat drop sliding down beside the head.
            let t = (time * 0.45).fract();
            let ctr = at(-0.95, -0.55 + t * 0.35);
            let a = alpha * (1.0 - smoothstep(0.7, 1.0, t));
            let blue = rgba(o, 0.45, 0.72, 1.0, a);
            let sz = 0.16 * r;
            let mut pb = PathBuilder::new();
            let tip = ctr + up * (sz * 1.6);
            pb.move_to(tip.x, tip.y);
            let l = ctr - right * sz;
            let rr = ctr + right * sz;
            let bot = ctr + down * sz;
            let c1 = l + up * (sz * 0.6);
            pb.quad_to(c1.x, c1.y, l.x, l.y);
            let c2 = l + down * sz;
            let c3 = rr + down * sz;
            pb.cubic_to(c2.x, c2.y, c3.x, c3.y, rr.x, rr.y);
            let c4 = rr + up * (sz * 0.6);
            pb.quad_to(c4.x, c4.y, tip.x, tip.y);
            pb.close();
            let _ = bot;
            if let Some(path) = pb.finish() {
                pm.fill_path(&path, &blue, FillRule::Winding, Transform::identity(), None);
                pm.stroke_path(&path, &rgba(o, 0.15, 0.3, 0.6, a), &stroke(line_w * 0.8), Transform::identity(), None);
            }
        }
        Mood::Sleepy => {
            // Z's drifting up and fading.
            for i in 0..3 {
                let t = (time * 0.35 + i as f32 / 3.0).fract();
                let sz = 0.12 + 0.1 * t;
                let ctr = at(0.85 + 0.35 * t, -0.7 - 0.7 * t);
                let a = alpha * smoothstep(0.0, 0.15, t) * (1.0 - smoothstep(0.75, 1.0, t));
                let zp = |u: f32, v: f32| ctr + right * (u * sz * r) + down * (v * sz * r);
                let z = [zp(-0.5, -0.5), zp(0.5, -0.5), zp(-0.5, 0.5), zp(0.5, 0.5)];
                if let Some(path) = poly(&z, false) {
                    pm.stroke_path(&path, &rgba(o, 0.55, 0.65, 1.0, a), &stroke((r * 0.045 * (sz / 0.17)).max(1.5)), Transform::identity(), None);
                }
            }
        }
    }
}

/// Draw the overlay straight onto a BGRA camera frame.
pub fn overlay_on_frame(data: &mut [u8], w: u32, h: u32, c: Vec2, r: f32, up: Vec2, e: &Expression, time: f32, mirror: bool) {
    if let Some(mut pm) = PixmapMut::from_bytes(data, w, h) {
        draw_expression_overlay(&mut pm, c, r, up, e, time, OverlayOpts { bgra: true, mirror });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::expression::tests_support::synthetic_face;

    fn gradient(w: usize, h: usize) -> Vec<u8> {
        let mut d = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                d[i] = (x * 255 / w) as u8;
                d[i + 1] = (y * 255 / h) as u8;
                d[i + 2] = (((x + y) * 7) % 255) as u8;
                d[i + 3] = 255;
            }
        }
        d
    }

    #[test]
    fn par_rows_visits_every_row_once() {
        let (w, h) = (17, 203);
        let mut d = vec![0u8; w * h * 4];
        par_rows(&mut d, w, h, |y, row| {
            for px in row.chunks_exact_mut(4) {
                px[0] = px[0].wrapping_add(1);
                px[1] = (y % 256) as u8;
            }
        });
        assert!(d.chunks_exact(4).all(|p| p[0] == 1));
        assert_eq!(d[(100 * w) * 4 + 1], 100);
    }

    #[test]
    fn cel_snaps_to_bands() {
        assert!((cel(0.05, 4.0) - 0.0).abs() < 1e-3);
        assert!((cel(0.2, 4.0) - 0.25).abs() < 1e-3);
        assert!((cel(0.5, 4.0) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn effects_keep_size_and_change_pixels() {
        let (w, h) = (160usize, 120usize);
        let face = synthetic_face();
        let mut p = EffectsProcessor::new();
        for params in [
            EffectParams { cartoon: 1.0, ..Default::default() },
            EffectParams { outlines: 1.0, ..Default::default() },
            EffectParams { enhance: 1.0, ..Default::default() },
            EffectParams { lighting: 1.0, ..Default::default() },
        ] {
            let orig = gradient(w, h);
            let mut d = orig.clone();
            p.apply(&mut d, w as u32, h as u32, &params, Some(&face));
            assert_eq!(d.len(), orig.len());
            assert!(d != orig, "{params:?} did nothing");
            assert!(d.chunks_exact(4).all(|px| px[3] == 255), "alpha preserved");
        }
        // Off = untouched.
        let orig = gradient(w, h);
        let mut d = orig.clone();
        p.apply(&mut d, w as u32, h as u32, &EffectParams::default(), Some(&face));
        assert_eq!(d, orig);
    }

    #[test]
    fn bulge_magnifies_the_center() {
        let (w, h) = (64usize, 64usize);
        // A small black dot at the center of a white image grows.
        let mut d = vec![255u8; w * h * 4];
        for y in 30..34 {
            for x in 30..34 {
                let i = (y * w + x) * 4;
                d[i..i + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        let dark = |d: &[u8]| d.chunks_exact(4).filter(|p| p[0] < 128).count();
        let before = dark(&d);
        EffectsProcessor::new().bulge(&mut d, w, h, Vec2::new(32.0, 32.0), 20.0, 0.4);
        assert!(dark(&d) > before, "{} -> {}", before, dark(&d));
    }

    #[test]
    fn overlays_draw_something_for_each_mood() {
        for mood in [Mood::Happy, Mood::Surprised, Mood::Angry, Mood::Sad, Mood::Sleepy] {
            let mut pm = Pixmap::new(200, 200).unwrap();
            let e = Expression { mood, mood_strength: 1.0, ..Default::default() };
            draw_expression_overlay(&mut pm.as_mut(), Vec2::new(100.0, 110.0), 50.0, Vec2::new(0.0, -1.0), &e, 0.3, OverlayOpts::default());
            assert!(pm.data().chunks_exact(4).any(|p| p[3] > 0), "{mood:?}");
        }
        let mut pm = Pixmap::new(50, 50).unwrap();
        let e = Expression { mood: Mood::Happy, mood_strength: 0.1, ..Default::default() };
        draw_expression_overlay(&mut pm.as_mut(), Vec2::new(25.0, 25.0), 10.0, Vec2::new(0.0, -1.0), &e, 0.0, OverlayOpts::default());
        assert!(pm.data().iter().all(|v| *v == 0), "weak moods draw nothing");
    }
}
