//! Screen + camera composition: layout model, scene geometry, transitions and rendering.

pub mod layout;
pub mod render;

use layout::Scene;
use std::time::{Duration, Instant};

pub use layout::{compute_scene, parse_hex_bgra, CameraBackground, Layout};
pub use render::{draw_laser, Background, CameraInput, Renderer, ScreenFit, ScreenInput};

/// Animates between scenes so layout changes made during recording appear as smooth
/// transitions in the recorded video.
pub struct SceneAnimator {
    from: Scene,
    to: Scene,
    start: Instant,
    duration: Duration,
    initialized: bool,
}

impl Default for SceneAnimator {
    fn default() -> Self {
        Self {
            from: Scene::default(),
            to: Scene::default(),
            start: Instant::now(),
            duration: Duration::from_millis(350),
            initialized: false,
        }
    }
}

impl SceneAnimator {
    pub fn retarget(&mut self, target: Scene, animate: bool, now: Instant) {
        if !self.initialized || !animate {
            self.from = target;
            self.to = target;
            self.initialized = true;
            self.start = now;
            return;
        }
        if target == self.to {
            return;
        }
        self.from = self.current(now);
        self.to = target;
        self.start = now;
    }

    pub fn current(&self, now: Instant) -> Scene {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32();
        if t >= 1.0 {
            return self.to;
        }
        Scene::lerp(&self.from, &self.to, ease_in_out_cubic(t.clamp(0.0, 1.0)))
    }

}

pub fn ease_in_out_cubic(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::layout::*;
    use super::*;

    #[test]
    fn animator_interpolates_and_settles() {
        let a = compute_scene(&Layout { kind: LayoutKind::Pip, ..Default::default() }, 1920, 1080, true, true);
        let b = compute_scene(&Layout { kind: LayoutKind::Split, ..Default::default() }, 1920, 1080, true, true);
        let t0 = Instant::now();
        let mut anim = SceneAnimator::default();
        anim.retarget(a, true, t0);
        assert_eq!(anim.current(t0), a);
        anim.retarget(b, true, t0);
        let mid = anim.current(t0 + Duration::from_millis(175));
        assert_ne!(mid, a);
        assert_ne!(mid, b);
        assert_eq!(anim.current(t0 + Duration::from_millis(400)), b);
    }
}
