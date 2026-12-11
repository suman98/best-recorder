//! CPU compositor: renders a [`Scene`] with screen and camera frames into a BGRA canvas.
//! Scaling uses SIMD (fast_image_resize); masking/borders only touch the edge pixels of each
//! element, interiors are plain row copies.

use super::layout::{ElementState, Scene};
use crate::frame::Frame;
use fast_image_resize as fr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenFit {
    /// Letterbox the source inside the element rect.
    Contain,
    /// Fill the element rect, cropping the source (used by the smart viewport, whose crop
    /// already matches the rect aspect).
    Fill,
}

pub struct ScreenInput<'a> {
    pub frame: &'a Frame,
    /// Source crop in frame pixels (x, y, w, h).
    pub crop: (f64, f64, f64, f64),
    pub fit: ScreenFit,
}

pub struct CameraInput<'a> {
    pub frame: &'a Frame,
    pub mirror: bool,
    pub border_color: [u8; 4],
    /// Use the frame's alpha channel (person cut-out).
    pub alpha: bool,
}

/// What fills the canvas behind the screen and camera.
pub enum Background<'a> {
    Color([u8; 4]),
    /// Cover-fitted image; the color shows if scaling fails.
    Image(&'a Frame, [u8; 4]),
}

pub struct Renderer {
    resizer: fr::Resizer,
    scratch: Vec<u8>,
    quality: fr::ResizeAlg,
    /// Background image scaled to the canvas, keyed by (image data address, image size, canvas size).
    bg_cache: Option<((usize, u32, u32, u32, u32), Vec<u8>)>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Renderer {
    pub fn new(high_quality: bool) -> Self {
        let quality = if high_quality {
            fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)
        } else {
            fr::ResizeAlg::Interpolation(fr::FilterType::Bilinear)
        };
        Self { resizer: fr::Resizer::new(), scratch: Vec::new(), quality, bg_cache: None }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        canvas: &mut [u8],
        cw: u32,
        ch: u32,
        background: Background<'_>,
        scene: &Scene,
        screen: Option<ScreenInput<'_>>,
        camera: Option<CameraInput<'_>>,
    ) {
        match background {
            Background::Color(c) => fill(canvas, cw as usize, c),
            Background::Image(img, fallback) => {
                let key = (img.data.as_ptr() as usize, img.width, img.height, cw, ch);
                if self.bg_cache.as_ref().map(|(k, _)| *k) != Some(key) {
                    self.bg_cache = crate::backgrounds::cover(&mut self.resizer, img, cw, ch, false).map(|b| (key, b));
                }
                match &self.bg_cache {
                    Some((_, b)) if b.len() == canvas.len() => canvas.copy_from_slice(b),
                    _ => fill(canvas, cw as usize, fallback),
                }
            }
        }
        let m = cw.min(ch) as f32;

        let screen = screen.filter(|_| scene.screen.opacity > 0.01);
        let camera = camera.filter(|_| scene.camera.opacity > 0.01);
        if !scene.screen_on_top {
            if let Some(s) = &screen {
                self.draw_screen(canvas, cw, ch, m, &scene.screen, s);
            }
        }
        if let Some(c) = &camera {
            self.draw_camera(canvas, cw, ch, m, &scene.camera, c);
        }
        if scene.screen_on_top {
            if let Some(s) = &screen {
                self.draw_screen(canvas, cw, ch, m, &scene.screen, s);
            }
        }
    }

    fn draw_screen(&mut self, canvas: &mut [u8], cw: u32, ch: u32, m: f32, el: &ElementState, s: &ScreenInput<'_>) {
        let (rx, ry, rw, rh) = el.rect.to_px(cw, ch);
        let (mut sx, mut sy, mut sw, mut sh) = s.crop;
        if sw < 1.0 || sh < 1.0 || rw < 1.0 || rh < 1.0 {
            return;
        }
        let (dx, dy, dw, dh) = match s.fit {
            ScreenFit::Contain => {
                let scale = (rw as f64 / sw).min(rh as f64 / sh);
                let dw = sw * scale;
                let dh = sh * scale;
                (rx as f64 + (rw as f64 - dw) / 2.0, ry as f64 + (rh as f64 - dh) / 2.0, dw, dh)
            }
            ScreenFit::Fill => {
                let target = rw as f64 / rh as f64;
                if sw / sh > target {
                    let nw = sh * target;
                    sx += (sw - nw) / 2.0;
                    sw = nw;
                } else {
                    let nh = sw / target;
                    sy += (sh - nh) / 2.0;
                    sh = nh;
                }
                (rx as f64, ry as f64, rw as f64, rh as f64)
            }
        };
        let (ox, oy) = (dx.round() as i32, dy.round() as i32);
        let (w, h) = (dw.round().max(1.0) as u32, dh.round().max(1.0) as u32);
        if !self.scale_into_scratch(s.frame, (sx, sy, sw, sh), w, h) {
            return;
        }
        let radius = (el.radius * m).min(w.min(h) as f32 / 2.0);
        blit(canvas, cw as usize, ch as usize, &self.scratch, w as usize, h as usize, ox, oy, radius, 0.0, [0; 4], el.opacity, false, false);
    }

    fn draw_camera(&mut self, canvas: &mut [u8], cw: u32, ch: u32, m: f32, el: &ElementState, c: &CameraInput<'_>) {
        let (rx, ry, rw, rh) = el.rect.to_px(cw, ch);
        let (ox, oy) = (rx.round() as i32, ry.round() as i32);
        let (w, h) = (rw.round().max(1.0) as u32, rh.round().max(1.0) as u32);
        // Cover-fit: crop the camera frame to the overlay's aspect.
        let (fw, fh) = (c.frame.width as f64, c.frame.height as f64);
        let target = w as f64 / h as f64;
        let crop = if fw / fh > target {
            let nw = fh * target;
            ((fw - nw) / 2.0, 0.0, nw, fh)
        } else {
            let nh = fw / target;
            (0.0, (fh - nh) / 2.0, fw, nh)
        };
        if !self.scale_into_scratch(c.frame, crop, w, h) {
            return;
        }
        let radius = (el.radius * m).min(w.min(h) as f32 / 2.0);
        let border = el.border * m;
        // A cut-out has no frame: drop the border so the person floats over the canvas.
        let border = if c.alpha { 0.0 } else { border };
        blit(canvas, cw as usize, ch as usize, &self.scratch, w as usize, h as usize, ox, oy, radius, border, c.border_color, el.opacity, c.mirror, c.alpha);
    }

    fn scale_into_scratch(&mut self, frame: &Frame, crop: (f64, f64, f64, f64), w: u32, h: u32) -> bool {
        let need = (w * h * 4) as usize;
        if self.scratch.len() != need {
            self.scratch.resize(need, 0);
        }
        let Ok(src) = fr::images::ImageRef::new(frame.width, frame.height, &frame.data, fr::PixelType::U8x4) else {
            return false;
        };
        let Ok(mut dst) = fr::images::Image::from_slice_u8(w, h, &mut self.scratch, fr::PixelType::U8x4) else {
            return false;
        };
        let (cx, cy, cwid, chei) = clamp_crop(crop, frame.width as f64, frame.height as f64);
        // Nothing to scale (a source already captured at the size it is shown): copy.
        if (cx, cy) == (0.0, 0.0) && (cwid, chei) == (frame.width as f64, frame.height as f64) && (w, h) == (frame.width, frame.height) {
            self.scratch.copy_from_slice(&frame.data[..need]);
            return true;
        }
        let opts = fr::ResizeOptions::new().resize_alg(self.quality).use_alpha(false).crop(cx, cy, cwid, chei);
        self.resizer.resize(&src, &mut dst, &opts).is_ok()
    }

    /// Downscale a full canvas (e.g. for preview / thumbnails).
    pub fn downscale(&mut self, src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Option<Vec<u8>> {
        let src = fr::images::ImageRef::new(sw, sh, src, fr::PixelType::U8x4).ok()?;
        let mut dst = fr::images::Image::new(dw, dh, fr::PixelType::U8x4);
        let opts = fr::ResizeOptions::new()
            .resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear))
            .use_alpha(false);
        self.resizer.resize(&src, &mut dst, &opts).ok()?;
        Some(dst.into_vec())
    }
}

/// Where the screen lands on the canvas: maps source pixels to canvas pixels as
/// `canvas = offset + (source - origin) * scale`, plus the visible clip rectangle.
struct Placement {
    origin: (f64, f64),
    scale: f64,
    offset: (f64, f64),
    clip: (f64, f64, f64, f64),
}

/// Mirrors the geometry of `Renderer::draw_screen`.
fn screen_placement(el: &ElementState, crop: (f64, f64, f64, f64), fit: ScreenFit, cw: u32, ch: u32) -> Option<Placement> {
    let (rx, ry, rw, rh) = el.rect.to_px(cw, ch);
    let (rx, ry, rw, rh) = (rx as f64, ry as f64, rw as f64, rh as f64);
    let (mut sx, mut sy, mut sw, sh) = crop;
    if sw < 1.0 || sh < 1.0 || rw < 1.0 || rh < 1.0 {
        return None;
    }
    Some(match fit {
        ScreenFit::Contain => {
            let scale = (rw / sw).min(rh / sh);
            let (dw, dh) = (sw * scale, sh * scale);
            let (ox, oy) = (rx + (rw - dw) / 2.0, ry + (rh - dh) / 2.0);
            Placement { origin: (sx, sy), scale, offset: (ox, oy), clip: (ox, oy, dw, dh) }
        }
        ScreenFit::Fill => {
            let target = rw / rh;
            if sw / sh > target {
                let nw = sh * target;
                sx += (sw - nw) / 2.0;
                sw = nw;
            } else {
                let nh = sw / target;
                sy += (sh - nh) / 2.0;
            }
            Placement { origin: (sx, sy), scale: rw / sw, offset: (rx, ry), clip: (rx, ry, rw, rh) }
        }
    })
}

/// Laser red (BGR order) and the near-white hot centre of the dot.
const LASER: [f32; 3] = [48.0, 48.0, 255.0];
const LASER_CORE: [f32; 3] = [225.0, 228.0, 255.0];

/// Draw laser-pointer stamps over the screen. `crop` and `fit` are the ones the screen was
/// drawn with; dots are relative to `crop`.
pub fn draw_laser(canvas: &mut [u8], cw: u32, ch: u32, scene: &Scene, crop: (f64, f64, f64, f64), fit: ScreenFit, dots: &[crate::laser::LaserDot]) {
    if dots.is_empty() || scene.screen.opacity <= 0.01 {
        return;
    }
    let Some(p) = screen_placement(&scene.screen, crop, fit, cw, ch) else { return };
    let head = 0.011 * cw.min(ch) as f64;
    for d in dots {
        let sx = crop.0 + d.u as f64 * crop.2;
        let sy = crop.1 + d.v as f64 * crop.3;
        let x = p.offset.0 + (sx - p.origin.0) * p.scale;
        let y = p.offset.1 + (sy - p.origin.1) * p.scale;
        // A camera drawn over the screen hides the dots under it.
        if !scene.screen_on_top && scene.camera.opacity > 0.5 && scene.camera.rect.contains(x as f32 / cw as f32, y as f32 / ch as f32) {
            continue;
        }
        let r = head * d.size as f64;
        // Only the head glows; trail stamps are soft cores so the stroke stays slim.
        let glow = if d.size >= 0.99 { r * 2.6 } else { 0.0 };
        stamp(canvas, cw, ch, x, y, r, glow, d.alpha * scene.screen.opacity, p.clip);
    }
}

#[allow(clippy::too_many_arguments)]
fn stamp(canvas: &mut [u8], cw: u32, ch: u32, x: f64, y: f64, r: f64, glow: f64, alpha: f32, clip: (f64, f64, f64, f64)) {
    if alpha <= 0.0 || r <= 0.0 {
        return;
    }
    let reach = r.max(glow) + 1.0;
    let x0 = (x - reach).max(clip.0).max(0.0).floor() as i64;
    let y0 = (y - reach).max(clip.1).max(0.0).floor() as i64;
    let x1 = (x + reach).min(clip.0 + clip.2).min(cw as f64).ceil() as i64;
    let y1 = (y + reach).min(clip.1 + clip.3).min(ch as f64).ceil() as i64;
    let feather = (r * 0.35).max(1.0);
    for py in y0..y1 {
        let row = py as usize * cw as usize * 4;
        for px in x0..x1 {
            let dx = px as f64 + 0.5 - x;
            let dy = py as f64 + 0.5 - y;
            let dist = (dx * dx + dy * dy).sqrt();
            let mut col = [0f32; 3];
            let mut a = 0f32;
            if glow > 0.0 && dist < glow {
                let g = (1.0 - dist / glow) as f32;
                a = g * g * 0.55;
                col = LASER;
            }
            let core = ((r - dist) / feather + 0.5).clamp(0.0, 1.0) as f32;
            if core > 0.0 {
                // Hot centre fading to red at the rim.
                let t = (dist / r).clamp(0.0, 1.0) as f32;
                let t = t * t;
                let c = [0, 1, 2].map(|i| LASER_CORE[i] * (1.0 - t) + LASER[i] * t);
                let na = core + a * (1.0 - core);
                col = [0, 1, 2].map(|i| (c[i] * core + col[i] * a * (1.0 - core)) / na.max(1e-6));
                a = na;
            }
            let a = a * alpha;
            if a <= 0.003 {
                continue;
            }
            let i = row + px as usize * 4;
            for k in 0..3 {
                canvas[i + k] = (canvas[i + k] as f32 * (1.0 - a) + col[k] * a).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn clamp_crop(c: (f64, f64, f64, f64), fw: f64, fh: f64) -> (f64, f64, f64, f64) {
    let w = c.2.clamp(1.0, fw);
    let h = c.3.clamp(1.0, fh);
    let x = c.0.clamp(0.0, fw - w);
    let y = c.1.clamp(0.0, fh - h);
    (x, y, w, h)
}

/// Fill a BGRA buffer with a solid color.
pub fn fill(buf: &mut [u8], width: usize, color: [u8; 4]) {
    let row = width * 4;
    if buf.len() < row || row == 0 {
        return;
    }
    for px in buf[..row].chunks_exact_mut(4) {
        px.copy_from_slice(&color);
    }
    let rows = buf.len() / row;
    for r in 1..rows {
        buf.copy_within(0..row, r * row);
    }
}

#[inline]
fn rounded_rect_sd(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let qx = (px - w * 0.5).abs() - (w * 0.5 - r);
    let qy = (py - h * 0.5).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn blend_px(dst: &mut [u8], src: [u8; 4], a: u32) {
    // a in 0..=256
    let inv = 256 - a;
    dst[0] = ((src[0] as u32 * a + dst[0] as u32 * inv) >> 8) as u8;
    dst[1] = ((src[1] as u32 * a + dst[1] as u32 * inv) >> 8) as u8;
    dst[2] = ((src[2] as u32 * a + dst[2] as u32 * inv) >> 8) as u8;
    dst[3] = 255;
}

/// Blit `src` (sw×sh BGRA) to `dst` at (ox, oy) with a rounded-rect mask, optional inner
/// border, global opacity, horizontal mirroring and (optionally) per-pixel source alpha.
/// Pixels outside `dst` are clipped.
#[allow(clippy::too_many_arguments)]
pub fn blit(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    src: &[u8],
    sw: usize,
    sh: usize,
    ox: i32,
    oy: i32,
    radius: f32,
    border: f32,
    border_color: [u8; 4],
    opacity: f32,
    mirror: bool,
    src_alpha: bool,
) {
    if sw == 0 || sh == 0 {
        return;
    }
    let radius = radius.max(0.0).min(sw.min(sh) as f32 / 2.0);
    let edge = (radius.max(if border > 0.0 { border + 1.5 } else { 0.0 }).ceil() as usize + 1).min(sw.max(sh));
    let opaque = opacity >= 0.999;
    let global = (opacity.clamp(0.0, 1.0) * 256.0) as u32;
    let x_start = (-ox).max(0) as usize;
    let x_end = ((dw as i32 - ox).max(0) as usize).min(sw);
    if x_start >= x_end {
        return;
    }
    let (fw, fh) = (sw as f32, sh as f32);
    let src_px = |x: usize, y: usize| -> [u8; 4] {
        let sx = if mirror { sw - 1 - x } else { x };
        let i = (y * sw + sx) * 4;
        [src[i], src[i + 1], src[i + 2], src[i + 3]]
    };

    let edge_pixel = |dst_row: &mut [u8], x: usize, y: usize| {
        let d = rounded_rect_sd(x as f32 + 0.5, y as f32 + 0.5, fw, fh, radius);
        let cov = (0.5 - d).clamp(0.0, 1.0);
        if cov <= 0.0 {
            return;
        }
        let mut c = src_px(x, y);
        if border > 0.0 {
            let inner = (0.5 - (d + border)).clamp(0.0, 1.0);
            let ia = (inner * 256.0) as u32;
            let mut b = border_color;
            blend_px(&mut b, c, ia);
            c = b;
        }
        let mut a = ((cov * 256.0) as u32 * global) >> 8;
        if src_alpha {
            a = (a * (c[3] as u32 + 1)) >> 8;
        }
        let dx = (ox + x as i32) as usize;
        blend_px(&mut dst_row[dx * 4..dx * 4 + 4], c, a);
    };

    for y in 0..sh {
        let cy = oy + y as i32;
        if cy < 0 || cy as usize >= dh {
            continue;
        }
        let row_start = cy as usize * dw * 4;
        let dst_row = &mut dst[row_start..row_start + dw * 4];
        let in_band = y < edge || y + edge >= sh;
        if in_band {
            for x in x_start..x_end {
                edge_pixel(dst_row, x, y);
            }
            continue;
        }
        let mid_start = edge.max(x_start).min(x_end);
        let mid_end = sw.saturating_sub(edge).min(x_end).max(mid_start);
        for x in x_start..mid_start {
            edge_pixel(dst_row, x, y);
        }
        for x in mid_end..x_end {
            edge_pixel(dst_row, x, y);
        }
        if mid_start < mid_end {
            let d0 = (ox + mid_start as i32) as usize * 4;
            let len = mid_end - mid_start;
            if opaque && !mirror && !src_alpha {
                let s0 = (y * sw + mid_start) * 4;
                dst_row[d0..d0 + len * 4].copy_from_slice(&src[s0..s0 + len * 4]);
            } else if opaque && !src_alpha {
                // Mirrored copy (the usual webcam case): the source row read backwards.
                let s_end = (y * sw + (sw - mid_start)) * 4;
                let s_row = &src[s_end - len * 4..s_end];
                for (d, s) in dst_row[d0..d0 + len * 4].chunks_exact_mut(4).zip(s_row.chunks_exact(4).rev()) {
                    d.copy_from_slice(s);
                }
            } else {
                for (k, x) in (mid_start..mid_end).enumerate() {
                    let c = src_px(x, y);
                    let p = &mut dst_row[d0 + k * 4..d0 + k * 4 + 4];
                    if src_alpha {
                        blend_px(p, c, (global * (c[3] as u32 + 1)) >> 8);
                    } else if opaque {
                        p.copy_from_slice(&c);
                    } else {
                        blend_px(p, c, global);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::*;
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 4]) -> Frame {
        let mut d = vec![0u8; (w * h * 4) as usize];
        fill(&mut d, w as usize, c);
        Frame::new(w, h, d)
    }

    fn px(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * w + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn renders_pip_scene() {
        let (cw, ch) = (640u32, 360u32);
        let layout = Layout { padding: 0.0, ..Default::default() };
        let scene = compute_scene(&layout, cw, ch, true, true);
        let screen = solid(1280, 720, [255, 0, 0, 255]); // blue (BGRA)
        let cam = solid(320, 240, [0, 255, 0, 255]); // green
        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        let mut r = Renderer::new(true);
        r.render(
            &mut canvas,
            cw,
            ch,
            Background::Color([0, 0, 0, 255]),
            &scene,
            Some(ScreenInput { frame: &screen, crop: (0.0, 0.0, 1280.0, 720.0), fit: ScreenFit::Contain }),
            Some(CameraInput { frame: &cam, mirror: true, border_color: [255, 255, 255, 255], alpha: false }),
        );
        assert_eq!(px(&canvas, cw, 10, 10), [255, 0, 0, 255]);
        let cr = scene.camera.rect;
        let (cx, cy) = (((cr.x + cr.w / 2.0) * cw as f32) as u32, ((cr.y + cr.h / 2.0) * ch as f32) as u32);
        assert_eq!(px(&canvas, cw, cx, cy), [0, 255, 0, 255]);
        // the circle's bounding-box corner stays screen-colored
        let (x0, y0) = ((cr.x * cw as f32) as u32 + 1, (cr.y * ch as f32) as u32 + 1);
        assert_eq!(px(&canvas, cw, x0, y0), [255, 0, 0, 255]);
    }

    #[test]
    fn custom_layout_draw_order() {
        let (cw, ch) = (640u32, 360u32);
        let screen = solid(1280, 720, [255, 0, 0, 255]);
        let cam = solid(320, 240, [0, 255, 0, 255]);
        let custom = CustomLayout { screen: RectF::new(0.0, 0.0, 0.6, 0.6), camera: RectF::new(0.4, 0.4, 0.5, 0.5), screen_on_top: false };
        let base = Layout { kind: LayoutKind::Custom, camera: CameraStyle { shape: CameraShape::Rect, corner_radius: 0.0, border_width: 0.0, ..Default::default() }, ..Default::default() };
        // A point in the overlap, and one in each element only.
        let (overlap, screen_only, cam_only) = ((320, 198), (60, 60), (520, 300));
        for on_top in [false, true] {
            let layout = Layout { custom: Some(CustomLayout { screen_on_top: on_top, ..custom }), ..base.clone() };
            let scene = compute_scene(&layout, cw, ch, true, true);
            let mut canvas = vec![0u8; (cw * ch * 4) as usize];
            Renderer::new(true).render(
                &mut canvas,
                cw,
                ch,
                Background::Color([0, 0, 0, 255]),
                &scene,
                Some(ScreenInput { frame: &screen, crop: (0.0, 0.0, 1280.0, 720.0), fit: ScreenFit::Fill }),
                Some(CameraInput { frame: &cam, mirror: false, border_color: [255, 255, 255, 255], alpha: false }),
            );
            assert_eq!(px(&canvas, cw, screen_only.0, screen_only.1), [255, 0, 0, 255]);
            assert_eq!(px(&canvas, cw, cam_only.0, cam_only.1), [0, 255, 0, 255]);
            let want = if on_top { [255, 0, 0, 255] } else { [0, 255, 0, 255] };
            assert_eq!(px(&canvas, cw, overlap.0, overlap.1), want, "screen on top: {on_top}");
        }
    }

    #[test]
    fn contain_letterboxes_with_background() {
        let (cw, ch) = (400u32, 400u32);
        let layout = Layout { kind: LayoutKind::ScreenOnly, ..Default::default() };
        let scene = compute_scene(&layout, cw, ch, true, false);
        let screen = solid(800, 400, [0, 0, 255, 255]);
        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        Renderer::new(true).render(
            &mut canvas,
            cw,
            ch,
            Background::Color([9, 9, 9, 255]),
            &scene,
            Some(ScreenInput { frame: &screen, crop: (0.0, 0.0, 800.0, 400.0), fit: ScreenFit::Contain }),
            None,
        );
        assert_eq!(px(&canvas, cw, 200, 10), [9, 9, 9, 255]);
        assert_eq!(px(&canvas, cw, 200, 200), [0, 0, 255, 255]);
    }

    #[test]
    fn laser_lands_where_the_screen_pixel_is() {
        let (cw, ch) = (400u32, 400u32);
        let layout = Layout { kind: LayoutKind::ScreenOnly, ..Default::default() };
        let scene = compute_scene(&layout, cw, ch, true, false);
        let screen = solid(800, 400, [0, 0, 0, 255]);
        let crop = (0.0, 0.0, 800.0, 400.0);
        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        Renderer::new(true).render(
            &mut canvas,
            cw,
            ch,
            Background::Color([9, 9, 9, 255]),
            &scene,
            Some(ScreenInput { frame: &screen, crop, fit: ScreenFit::Contain }),
            None,
        );
        // Screen is letterboxed to 400x200 at y=100; source (600, 100) -> canvas (300, 150).
        let dot = crate::laser::LaserDot { u: 0.75, v: 0.25, size: 1.0, alpha: 1.0 };
        draw_laser(&mut canvas, cw, ch, &scene, crop, ScreenFit::Contain, &[dot]);
        let c = px(&canvas, cw, 300, 150);
        assert!(c[2] > 200, "laser centre: {c:?}");
        // Red rim, and nothing drawn outside the screen area (letterbox above y=100).
        let rim = px(&canvas, cw, 303, 150);
        assert!(rim[2] > 200 && rim[1] < c[1], "rim should be redder than the hot centre: {rim:?} vs {c:?}");
        let outside = crate::laser::LaserDot { u: 0.75, v: 0.0, size: 1.0, alpha: 1.0 };
        draw_laser(&mut canvas, cw, ch, &scene, crop, ScreenFit::Contain, &[outside]);
        assert_eq!(px(&canvas, cw, 300, 95), [9, 9, 9, 255]);
    }

    #[test]
    fn image_background_fills_letterbox() {
        let (cw, ch) = (400u32, 400u32);
        let layout = Layout { kind: LayoutKind::ScreenOnly, ..Default::default() };
        let scene = compute_scene(&layout, cw, ch, true, false);
        let screen = solid(800, 400, [0, 0, 255, 255]);
        let picture = solid(300, 200, [0, 200, 0, 255]);
        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        let mut r = Renderer::new(true);
        for _ in 0..2 {
            // Second pass exercises the scaled-image cache.
            r.render(
                &mut canvas,
                cw,
                ch,
                Background::Image(&picture, [9, 9, 9, 255]),
                &scene,
                Some(ScreenInput { frame: &screen, crop: (0.0, 0.0, 800.0, 400.0), fit: ScreenFit::Contain }),
                None,
            );
            assert_eq!(px(&canvas, cw, 200, 10), [0, 200, 0, 255]);
            assert_eq!(px(&canvas, cw, 200, 200), [0, 0, 255, 255]);
        }
    }

    #[test]
    fn blit_clips_out_of_bounds() {
        let mut dst = vec![0u8; 10 * 10 * 4];
        let src = vec![200u8; 8 * 8 * 4];
        blit(&mut dst, 10, 10, &src, 8, 8, -4, 6, 2.0, 1.0, [1, 2, 3, 255], 0.5, true, false);
        blit(&mut dst, 10, 10, &src, 8, 8, 20, 20, 0.0, 0.0, [0; 4], 1.0, false, true);
    }
}

#[cfg(test)]
mod bench {
    use super::super::layout::*;
    use super::*;

    /// The mirrored fast path must flip every row exactly, including partly clipped ones.
    #[test]
    fn mirrored_blit_flips_rows() {
        let (sw, sh) = (40usize, 20usize);
        let src: Vec<u8> = (0..sw * sh).flat_map(|i| [(i % 251) as u8, (i / 7 % 251) as u8, (i % 13) as u8, 255]).collect();
        for ox in [0i32, -5, 30] {
            let (dw, dh) = (60usize, 30usize);
            let mut dst = vec![0u8; dw * dh * 4];
            blit(&mut dst, dw, dh, &src, sw, sh, ox, 3, 0.0, 0.0, [0; 4], 1.0, true, false);
            for y in 0..sh {
                for x in 0..sw {
                    let dx = ox + x as i32;
                    if dx < 0 || dx as usize >= dw {
                        continue;
                    }
                    let d = ((y + 3) * dw + dx as usize) * 4;
                    let s = (y * sw + (sw - 1 - x)) * 4;
                    assert_eq!(&dst[d..d + 4], &src[s..s + 4], "ox {ox} x {x} y {y}");
                }
            }
        }
    }

    /// `cargo test --release render_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn render_bench() {
        let screen = Frame::new(3024, 1964, vec![128u8; 3024 * 1964 * 4]);
        let cam = Frame::new(1280, 720, vec![90u8; 1280 * 720 * 4]);
        for (cw, ch, kind) in [(1920u32, 1080u32, LayoutKind::Pip), (1080, 1920, LayoutKind::Split)] {
            let layout = Layout { kind, split_side: Side::Top, ..Default::default() };
            let scene = compute_scene(&layout, cw, ch, true, true);
            let mut canvas = vec![0u8; (cw * ch * 4) as usize];
            let mut r = Renderer::new(true);
            let n = 60;
            let t = std::time::Instant::now();
            for _ in 0..n {
                r.render(
                    &mut canvas, cw, ch, Background::Color([0, 0, 0, 255]), &scene,
                    Some(ScreenInput { frame: &screen, crop: (600.0, 0.0, 1100.0, 1964.0), fit: ScreenFit::Fill }),
                    Some(CameraInput { frame: &cam, mirror: true, border_color: [255; 4], alpha: false }),
                );
            }
            println!("{cw}x{ch} {kind:?}: {:.2} ms/frame", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
        }
    }
}
