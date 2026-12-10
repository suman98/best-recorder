//! Smart mouse-following viewport for social (portrait/square) recording.
//!
//! The viewport is a crop of the captured screen with the aspect of the destination area.
//! It only moves when the pointer leaves a dead zone, eases with a critically damped spring,
//! and is always clamped to the screen so no empty area is ever exposed.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrackingSettings {
    /// 1.0 = viewport as tall as the screen; 2.0 = half the screen height, etc.
    pub zoom: f32,
    /// Fraction of the viewport (per side) the pointer may enter before the viewport moves.
    /// Larger = more sensitive (moves earlier). 0.05..0.45
    pub edge_margin: f32,
    /// 0 = snappy, 1 = very smooth.
    pub smoothing: f32,
    /// Automatically zoom out on fast pointer movement and zoom in on clicks.
    pub dynamic_zoom: bool,
    /// When false the viewport stays at `manual_center`.
    pub follow: bool,
    /// Normalized center (0..1) used while `follow` is false.
    pub manual_center: Option<(f32, f32)>,
}

impl Default for TrackingSettings {
    fn default() -> Self {
        Self { zoom: 1.0, edge_margin: 0.22, smoothing: 0.55, dynamic_zoom: false, follow: true, manual_center: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// One axis of a critically damped spring ("SmoothDamp").
#[derive(Debug, Clone, Copy, Default)]
struct Spring {
    vel: f64,
}

impl Spring {
    fn step(&mut self, current: f64, target: f64, smooth_time: f64, dt: f64) -> f64 {
        let st = smooth_time.max(1e-3);
        let omega = 2.0 / st;
        let x = omega * dt;
        let exp = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
        let change = current - target;
        let temp = (self.vel + omega * change) * dt;
        self.vel = (self.vel - omega * temp) * exp;
        let out = target + (change + temp) * exp;
        // Prevent overshoot.
        if (target - current > 0.0) == (out > target) {
            self.vel = 0.0;
            return target;
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct SmartViewport {
    cx: f64,
    cy: f64,
    tx: f64,
    ty: f64,
    zoom: f64,
    sx: Spring,
    sy: Spring,
    sz: Spring,
    initialized: bool,
    last_cursor: Option<(f64, f64)>,
    speed: f64,
    click_boost: f64,
    was_down: bool,
}

impl SmartViewport {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Viewport size for a source and destination aspect at a given zoom.
    pub fn size_for(src_w: f64, src_h: f64, aspect: f64, zoom: f64) -> (f64, f64) {
        let zoom = zoom.max(1.0);
        let mut h = src_h / zoom;
        let mut w = h * aspect;
        if w > src_w {
            w = src_w;
            h = w / aspect;
        }
        if h > src_h {
            h = src_h;
            w = h * aspect;
        }
        (w.max(1.0), h.max(1.0))
    }

    fn clamp_center(c: f64, half: f64, extent: f64) -> f64 {
        if half * 2.0 >= extent {
            extent / 2.0
        } else {
            c.clamp(half, extent - half)
        }
    }

    /// Advance the viewport. `cursor` is in source pixels (None when the pointer is on
    /// another screen). Returns the crop rectangle in source pixels.
    pub fn update(
        &mut self,
        dt: f64,
        cursor: Option<(f64, f64)>,
        mouse_down: bool,
        src_w: f64,
        src_h: f64,
        aspect: f64,
        s: &TrackingSettings,
    ) -> Viewport {
        let dt = dt.clamp(0.0, 0.25);
        let base_zoom = (s.zoom as f64).clamp(1.0, 5.0);

        // Pointer speed (screen heights per second) and click activity for dynamic zoom.
        if let (Some(c), Some(l)) = (cursor, self.last_cursor) {
            if dt > 0.0 {
                let v = ((c.0 - l.0).hypot(c.1 - l.1) / src_h) / dt;
                let a = (dt / 0.25).min(1.0);
                self.speed += (v - self.speed) * a;
            }
        }
        self.last_cursor = cursor;
        if mouse_down && !self.was_down {
            self.click_boost = 1.0;
        }
        self.was_down = mouse_down;
        self.click_boost = (self.click_boost - dt / 2.5).max(0.0);

        let target_zoom = if s.dynamic_zoom && s.follow {
            let fast = ((self.speed - 0.6) / 1.4).clamp(0.0, 1.0);
            let z = base_zoom * (1.0 + 0.35 * self.click_boost) * (1.0 - 0.3 * fast);
            z.max(1.0)
        } else {
            base_zoom
        };
        if !self.initialized {
            self.zoom = target_zoom;
        } else {
            self.zoom = self.sz.step(self.zoom, target_zoom, 0.45, dt).max(1.0);
        }

        let (w, h) = Self::size_for(src_w, src_h, aspect, self.zoom);

        if !self.initialized {
            let (x, y) = cursor.unwrap_or((src_w / 2.0, src_h / 2.0));
            self.cx = x;
            self.cy = y;
            self.tx = x;
            self.ty = y;
            self.initialized = true;
        }

        if !s.follow {
            let (mx, my) = s.manual_center.unwrap_or((0.5, 0.5));
            self.tx = mx as f64 * src_w;
            self.ty = my as f64 * src_h;
        } else if let Some((px, py)) = cursor {
            // Dead zone: the inner part of the *target* viewport. When the pointer leaves
            // it, re-aim so the pointer lands half-way between center and dead-zone edge,
            // which leaves context ahead of the pointer without constant motion.
            let m = (s.edge_margin as f64).clamp(0.02, 0.45);
            let half_in_x = w / 2.0 - m * w;
            let half_in_y = h / 2.0 - m * h;
            let dx = px - self.tx;
            let dy = py - self.ty;
            if dx.abs() > half_in_x {
                self.tx = px - dx.signum() * half_in_x * 0.5;
            }
            if dy.abs() > half_in_y {
                self.ty = py - dy.signum() * half_in_y * 0.5;
            }
        }
        self.tx = Self::clamp_center(self.tx, w / 2.0, src_w);
        self.ty = Self::clamp_center(self.ty, h / 2.0, src_h);

        let smooth_time = 0.06 + (s.smoothing as f64).clamp(0.0, 1.0) * 0.8;
        self.cx = self.sx.step(self.cx, self.tx, smooth_time, dt);
        self.cy = self.sy.step(self.cy, self.ty, smooth_time, dt);
        self.cx = Self::clamp_center(self.cx, w / 2.0, src_w);
        self.cy = Self::clamp_center(self.cy, h / 2.0, src_h);

        Viewport { x: self.cx - w / 2.0, y: self.cy - h / 2.0, w, h }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = 3024.0;
    const H: f64 = 1964.0;
    const PORTRAIT: f64 = 9.0 / 16.0;

    fn inside(v: &Viewport) -> bool {
        v.x >= -1e-6 && v.y >= -1e-6 && v.x + v.w <= W + 1e-6 && v.y + v.h <= H + 1e-6
    }

    #[test]
    fn viewport_never_leaves_screen() {
        let s = TrackingSettings { zoom: 1.5, dynamic_zoom: true, ..Default::default() };
        let mut vp = SmartViewport::default();
        let points = [(0.0, 0.0), (W, H), (W, 0.0), (0.0, H), (W / 2.0, H / 2.0), (-500.0, 9000.0)];
        for i in 0..600 {
            let c = points[(i / 40) % points.len()];
            let v = vp.update(1.0 / 60.0, Some(c), i % 50 == 0, W, H, PORTRAIT, &s);
            assert!(inside(&v), "{v:?}");
            assert!(((v.w / v.h) - PORTRAIT).abs() < 1e-6);
        }
    }

    #[test]
    fn small_moves_inside_dead_zone_do_not_move_viewport() {
        let s = TrackingSettings::default();
        let mut vp = SmartViewport::default();
        let start = vp.update(1.0 / 60.0, Some((1500.0, 1000.0)), false, W, H, PORTRAIT, &s);
        let mut last = start;
        for i in 0..120 {
            let jitter = (i as f64 * 0.7).sin() * 40.0;
            last = vp.update(1.0 / 60.0, Some((1500.0 + jitter, 1000.0 - jitter)), false, W, H, PORTRAIT, &s);
        }
        assert!((last.x - start.x).abs() < 1e-6 && (last.y - start.y).abs() < 1e-6);
    }

    #[test]
    fn follows_pointer_to_edge_smoothly() {
        let s = TrackingSettings { smoothing: 0.3, ..Default::default() };
        let mut vp = SmartViewport::default();
        vp.update(1.0 / 60.0, Some((800.0, 1000.0)), false, W, H, PORTRAIT, &s);
        let mut prev = vp.update(1.0 / 60.0, Some((2800.0, 1000.0)), false, W, H, PORTRAIT, &s);
        let mut max_step: f64 = 0.0;
        for _ in 0..240 {
            let v = vp.update(1.0 / 60.0, Some((2800.0, 1000.0)), false, W, H, PORTRAIT, &s);
            max_step = max_step.max((v.x - prev.x).abs());
            prev = v;
        }
        // pointer is now inside the viewport, with the viewport pinned near the right edge
        assert!(prev.x <= 2800.0 && 2800.0 <= prev.x + prev.w);
        assert!(max_step < 200.0, "movement should be eased, got step {max_step}");
    }

    #[test]
    fn manual_mode_uses_manual_center() {
        let s = TrackingSettings { follow: false, manual_center: Some((0.0, 0.0)), smoothing: 0.0, ..Default::default() };
        let mut vp = SmartViewport::default();
        let mut v = vp.update(0.016, Some((2000.0, 1000.0)), false, W, H, PORTRAIT, &s);
        for _ in 0..200 {
            v = vp.update(0.016, Some((2000.0, 1000.0)), false, W, H, PORTRAIT, &s);
        }
        assert!(v.x.abs() < 1.0 && v.y.abs() < 1.0);
    }
}
