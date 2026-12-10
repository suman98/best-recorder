//! Laser pointer: hold the left mouse button still for a moment, then move to point. A glowing
//! dot with a short fading trail is drawn into the video over the screen.
//!
//! The press must stay (nearly) still until it activates, so ordinary drags and text selection
//! never turn into laser strokes.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How long the button must be held still before the laser turns on.
pub const HOLD: Duration = Duration::from_millis(300);
/// Movement (fraction of the source's shorter side) that cancels activation for this press.
const STILL: f64 = 0.02;
/// A press shows the charging ring only after this long, so ordinary clicks show nothing.
const RING_DELAY: Duration = Duration::from_millis(90);
/// How long trail points stay visible.
const TRAIL: f64 = 0.45;
/// How long the dot takes to fade after release.
const FADE: f64 = 0.3;

/// One stamp of the laser, relative to the screen crop: `u`, `v` in 0..1 across the crop,
/// `size` and `alpha` in 0..1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LaserDot {
    pub u: f32,
    pub v: f32,
    pub size: f32,
    pub alpha: f32,
}

impl LaserDot {
    pub fn to_array(self) -> [f32; 4] {
        [self.u, self.v, self.size, self.alpha]
    }
    pub fn from_array(a: [f32; 4]) -> Self {
        Self { u: a[0], v: a[1], size: a[2], alpha: a[3] }
    }
}

struct Press {
    at: Instant,
    pos: Option<(f64, f64)>,
    dragged: bool,
}

#[derive(Default)]
pub struct LaserPointer {
    press: Option<Press>,
    active: bool,
    released_at: Option<Instant>,
    /// Recent cursor positions in source pixels.
    points: VecDeque<(Instant, f64, f64)>,
    head: Option<(f64, f64)>,
}

impl LaserPointer {
    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// While a still press is building up to activation: its position (same space as the
    /// cursor) and progress 0..1. Shown on screen so the presenter knows to keep holding.
    pub fn charge(&self, now: Instant) -> Option<(f64, f64, f32)> {
        let p = self.press.as_ref()?;
        if self.active || p.dragged {
            return None;
        }
        let held = now.duration_since(p.at);
        if held < RING_DELAY {
            return None;
        }
        let (x, y) = p.pos?;
        Some((x, y, (held.as_secs_f32() / HOLD.as_secs_f32()).min(1.0)))
    }

    /// Advance with the current pointer state. `cursor` is in source-frame pixels (None when
    /// the pointer is outside the captured area). Returns the stamps to draw, relative to
    /// `crop` (x, y, w, h) in the same pixel space.
    pub fn update(&mut self, now: Instant, cursor: Option<(f64, f64)>, down: bool, src_min_side: f64, crop: (f64, f64, f64, f64)) -> Vec<LaserDot> {
        if down {
            let press = self.press.get_or_insert(Press { at: now, pos: cursor, dragged: false });
            if press.pos.is_none() {
                // Pressed outside the captured area: start counting once inside.
                press.pos = cursor;
                press.at = now;
            }
            if !self.active && !press.dragged {
                let moved = match (press.pos, cursor) {
                    (Some(a), Some(b)) => ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt() > STILL * src_min_side,
                    _ => false,
                };
                if moved {
                    press.dragged = true;
                } else if now.duration_since(press.at) >= HOLD && cursor.is_some() {
                    log::info!("laser: on");
                    self.active = true;
                    self.released_at = None;
                    self.points.clear();
                }
            }
        } else {
            self.press = None;
            if self.active {
                self.active = false;
                self.released_at = Some(now);
            }
        }
        if self.active {
            if let Some((x, y)) = cursor {
                self.points.push_back((now, x, y));
                self.head = Some((x, y));
            }
        }
        while self.points.front().is_some_and(|(t, _, _)| now.duration_since(*t).as_secs_f64() > TRAIL) {
            self.points.pop_front();
        }
        self.dots(now, src_min_side, crop)
    }

    fn dots(&mut self, now: Instant, src_min_side: f64, crop: (f64, f64, f64, f64)) -> Vec<LaserDot> {
        let head_alpha = match (self.active, self.released_at) {
            (true, _) => 1.0,
            (false, Some(r)) => (1.0 - now.duration_since(r).as_secs_f64() / FADE).max(0.0),
            _ => 0.0,
        };
        if head_alpha <= 0.0 && self.points.is_empty() {
            self.head = None;
            return Vec::new();
        }
        let (cx, cy, cw, ch) = crop;
        if cw < 1.0 || ch < 1.0 {
            return Vec::new();
        }
        let rel = |x: f64, y: f64| (((x - cx) / cw) as f32, ((y - cy) / ch) as f32);
        let mut out = Vec::new();
        // Trail: stamps along the path, shrinking and fading with age.
        let step = (0.004 * src_min_side).max(1.0);
        let pts: Vec<_> = self.points.iter().copied().collect();
        for w in pts.windows(2) {
            let ((t0, x0, y0), (t1, x1, y1)) = (w[0], w[1]);
            let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
            let n = ((len / step).ceil() as usize).clamp(1, 64);
            for k in 0..n {
                let f = k as f64 / n as f64;
                let age = now.duration_since(t0).as_secs_f64() * (1.0 - f) + now.duration_since(t1).as_secs_f64() * f;
                let life = (1.0 - age / TRAIL).clamp(0.0, 1.0) as f32;
                if life <= 0.02 {
                    continue;
                }
                let (u, v) = rel(x0 + (x1 - x0) * f, y0 + (y1 - y0) * f);
                out.push(LaserDot { u, v, size: 0.35 + 0.45 * life, alpha: 0.75 * life * life });
            }
            if out.len() > 400 {
                break;
            }
        }
        if let (Some((x, y)), true) = (self.head, head_alpha > 0.0) {
            let (u, v) = rel(x, y);
            out.push(LaserDot { u, v, size: 1.0, alpha: head_alpha as f32 });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CROP: (f64, f64, f64, f64) = (0.0, 0.0, 1000.0, 500.0);

    fn run(l: &mut LaserPointer, t0: Instant, ms: u64, cursor: (f64, f64), down: bool) -> Vec<LaserDot> {
        l.update(t0 + Duration::from_millis(ms), Some(cursor), down, 500.0, CROP)
    }

    #[test]
    fn long_still_press_activates() {
        let (mut l, t0) = (LaserPointer::default(), Instant::now());
        assert!(run(&mut l, t0, 0, (100.0, 100.0), true).is_empty());
        assert!(run(&mut l, t0, 200, (101.0, 100.0), true).is_empty());
        let dots = run(&mut l, t0, 400, (101.0, 100.0), true);
        assert!(l.is_active());
        let head = dots.last().unwrap();
        assert!((head.u - 0.101).abs() < 1e-3 && (head.v - 0.2).abs() < 1e-3 && head.alpha == 1.0);
        // Moving while active leaves a trail.
        let dots = run(&mut l, t0, 450, (200.0, 150.0), true);
        assert!(dots.len() > 5, "trail stamps: {}", dots.len());
    }

    #[test]
    fn drags_and_short_clicks_do_not_activate() {
        let (mut l, t0) = (LaserPointer::default(), Instant::now());
        run(&mut l, t0, 0, (100.0, 100.0), true);
        run(&mut l, t0, 100, (160.0, 100.0), true); // dragging
        assert!(run(&mut l, t0, 600, (160.0, 100.0), true).is_empty());
        assert!(!l.is_active());
        run(&mut l, t0, 700, (160.0, 100.0), false);
        run(&mut l, t0, 800, (160.0, 100.0), true);
        run(&mut l, t0, 900, (160.0, 100.0), false); // short click
        assert!(!l.is_active());
    }

    #[test]
    fn fades_out_after_release() {
        let (mut l, t0) = (LaserPointer::default(), Instant::now());
        run(&mut l, t0, 0, (100.0, 100.0), true);
        run(&mut l, t0, 400, (100.0, 100.0), true);
        let d = run(&mut l, t0, 500, (100.0, 100.0), false);
        assert!(!d.is_empty() && !l.is_active());
        assert!(run(&mut l, t0, 1400, (100.0, 100.0), false).is_empty());
    }

    #[test]
    fn charge_ring_builds_up_then_hands_over() {
        let (mut l, t0) = (LaserPointer::default(), Instant::now());
        run(&mut l, t0, 0, (100.0, 100.0), true);
        assert!(l.charge(t0 + Duration::from_millis(40)).is_none(), "quick clicks show nothing");
        run(&mut l, t0, 150, (102.0, 100.0), true);
        let (x, _, p) = l.charge(t0 + Duration::from_millis(150)).unwrap();
        assert!(x == 100.0 && (p - 0.5).abs() < 0.01);
        run(&mut l, t0, 320, (102.0, 100.0), true);
        assert!(l.is_active() && l.charge(t0 + Duration::from_millis(320)).is_none());
    }
}
