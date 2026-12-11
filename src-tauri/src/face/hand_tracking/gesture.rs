//! Gesture recognition from a tracked hand.
//!
//! Each frame the hand is reduced to [`FingerStates`] (how extended each finger is, how close
//! thumb and index tips are, where the thumb points). Static gestures are templates over those
//! states ([`TEMPLATES`]; a custom gesture is one more entry), scored 0..1. A gesture only
//! becomes the recognized one after holding for a moment, and lets go with some hysteresis,
//! so a hand passing through a shape on its way somewhere else is not reported. Waving is
//! recognized from the wrist swinging side to side with an open hand.

use super::kinematics::HandPose;
use super::landmarks::{INDEX, MIDDLE, PINKY, THUMB, WRIST};
use super::HAND_POINTS;
use crate::face::{smoothstep, Vec2, Vec3};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Gesture {
    OpenPalm,
    Fist,
    ThumbsUp,
    ThumbsDown,
    Pointing,
    Peace,
    Ok,
    Pinch,
    Wave,
    /// Index and little finger up.
    RockOn,
    /// Thumb and little finger out.
    CallMe,
}

/// The recognized gesture of one hand.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GestureReading {
    pub gesture: Gesture,
    /// 0..1.
    pub confidence: f32,
    /// Seconds it has been held.
    pub held: f32,
}

/// How a hand's fingers are set this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FingerStates {
    /// Thumb extension, 0 (folded across the palm) .. 1 (out).
    pub thumb: f32,
    /// Index, middle, ring, pinky extension, 0 (curled) .. 1 (straight).
    pub fingers: [f32; 4],
    /// Thumb tip to index tip, in palm lengths.
    pub pinch: f32,
    /// The thumb's direction in the picture (unit, y down).
    pub thumb_dir: Vec2,
    /// Angle between the index and middle fingers in the picture (radians).
    pub v_angle: f32,
}

impl FingerStates {
    pub fn measure(pose: &HandPose, pts: &[Vec3; HAND_POINTS]) -> FingerStates {
        let palm = (pts[MIDDLE[0]] - pts[WRIST]).len().max(1e-3);
        let w = pts[WRIST];
        let fingers = std::array::from_fn(|f| {
            let idx = super::landmarks::FINGERS[f];
            // Two cues: the joint angles, and how far the tip reaches past the knuckle from
            // the wrist (robust when the finger points at the camera and the angles rely on
            // the noisier depth).
            let by_angle = 1.0 - pose.fingers[f].curl();
            let reach = (pts[idx[3]] - w).len() / (pts[idx[0]] - w).len().max(1e-3);
            let by_reach = smoothstep(1.15, 1.7, reach);
            0.5 * (by_angle + by_reach)
        });
        // An extended thumb is long (straight) and its tip is away from the palm; a folded one
        // bends and rests over the fingers.
        let thumb_len = (pts[THUMB[3]] - pts[THUMB[0]]).len() / palm;
        let thumb_away = (pts[THUMB[3]] - pts[PINKY[0]]).len() / palm;
        let thumb = smoothstep(0.62, 0.82, thumb_len).min(smoothstep(0.55, 0.85, thumb_away));
        let pinch = (pts[THUMB[3]] - pts[INDEX[3]]).len() / palm;
        let thumb_dir = (pts[THUMB[3]].xy() - pts[THUMB[1]].xy()).norm();
        let (a, b) = ((pts[INDEX[3]].xy() - pts[INDEX[0]].xy()).norm(), (pts[MIDDLE[3]].xy() - pts[MIDDLE[0]].xy()).norm());
        let v_angle = (a.x * b.x + a.y * b.y).clamp(-1.0, 1.0).acos();
        FingerStates { thumb, fingers, pinch, thumb_dir, v_angle }
    }

    /// Extended fingers, thumb included (for counting).
    pub fn count(&self) -> u8 {
        self.fingers.iter().filter(|&&e| e > 0.6).count() as u8 + u8::from(self.thumb > 0.6)
    }

    /// Thumb and index tips touching, 0..1.
    pub fn pinching(&self) -> f32 {
        1.0 - smoothstep(0.18, 0.4, self.pinch)
    }
}

/// What a template wants from a finger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Out,
    In,
    Any,
}

/// A static gesture as finger states, plus an optional extra condition (0..1).
pub struct GestureTemplate {
    pub gesture: Gesture,
    pub thumb: Want,
    /// Index, middle, ring, pinky.
    pub fingers: [Want; 4],
    pub extra: Option<fn(&FingerStates) -> f32>,
}

use Want::{Any, In, Out};

/// Built-in gestures, in priority order (earlier wins a tie).
pub const TEMPLATES: &[GestureTemplate] = &[
    GestureTemplate { gesture: Gesture::Ok, thumb: Any, fingers: [Any, Out, Out, Out], extra: Some(|s| s.pinching()) },
    GestureTemplate { gesture: Gesture::ThumbsUp, thumb: Out, fingers: [In, In, In, In], extra: Some(|s| smoothstep(0.3, 0.7, -s.thumb_dir.y)) },
    GestureTemplate { gesture: Gesture::ThumbsDown, thumb: Out, fingers: [In, In, In, In], extra: Some(|s| smoothstep(0.3, 0.7, s.thumb_dir.y)) },
    GestureTemplate { gesture: Gesture::Peace, thumb: Any, fingers: [Out, Out, In, In], extra: Some(|s| 0.7 + 0.3 * smoothstep(0.12, 0.3, s.v_angle)) },
    GestureTemplate { gesture: Gesture::RockOn, thumb: Any, fingers: [Out, In, In, Out], extra: None },
    GestureTemplate { gesture: Gesture::CallMe, thumb: Out, fingers: [In, In, In, Out], extra: None },
    GestureTemplate { gesture: Gesture::Pointing, thumb: Any, fingers: [Out, In, In, In], extra: None },
    GestureTemplate { gesture: Gesture::Pinch, thumb: Any, fingers: [Any, Any, Any, Any], extra: Some(|s| s.pinching() * smoothstep(0.15, 0.35, s.fingers[0]) * (1.0 - 0.6 * s.fingers[1].min(s.fingers[2]).min(s.fingers[3]))) },
    GestureTemplate { gesture: Gesture::OpenPalm, thumb: Out, fingers: [Out, Out, Out, Out], extra: None },
    GestureTemplate { gesture: Gesture::Fist, thumb: In, fingers: [In, In, In, In], extra: None },
];

fn want(w: Want, extension: f32) -> f32 {
    match w {
        Out => smoothstep(0.35, 0.75, extension),
        In => 1.0 - smoothstep(0.25, 0.6, extension),
        Any => 1.0,
    }
}

impl GestureTemplate {
    pub fn score(&self, s: &FingerStates) -> f32 {
        let mut k = want(self.thumb, s.thumb);
        for (w, e) in self.fingers.iter().zip(s.fingers) {
            k = k.min(want(*w, e));
        }
        k * self.extra.map_or(1.0, |f| f(s))
    }
}

/// The best-matching static gesture and its score (only scores above 0.5).
pub fn classify(s: &FingerStates) -> Option<(Gesture, f32)> {
    let mut best: Option<(Gesture, f32)> = None;
    for t in TEMPLATES {
        let k = t.score(s);
        if k > 0.5 && best.is_none_or(|b| k > b.1 + 0.05) {
            best = Some((t.gesture, k));
        }
    }
    best
}

/// A gesture needs to hold this long (seconds) to be recognized…
const ONSET: f32 = 0.12;
/// …and is let go after scoring low for this long.
const RELEASE: f32 = 0.18;
/// Wrist history kept for waving (seconds).
const WAVE_WINDOW: f32 = 1.4;

/// Per-hand recognizer with temporal smoothing.
#[derive(Debug, Default)]
pub struct GestureRecognizer {
    time: f32,
    candidate: Option<(Gesture, f32)>,
    stable: Option<GestureReading>,
    weak_for: f32,
    /// (time, wrist x in palm lengths, openness)
    wrist: VecDeque<(f32, f32, f32)>,
}

impl GestureRecognizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feed one tracked frame; returns the recognized gesture, if any.
    pub fn update(&mut self, states: &FingerStates, pts: &[Vec3; HAND_POINTS], dt: f32) -> Option<GestureReading> {
        self.time += dt;
        let palm = (pts[MIDDLE[0]] - pts[WRIST]).len().max(1e-3);
        let open = TEMPLATES.iter().find(|t| t.gesture == Gesture::OpenPalm).map_or(0.0, |t| t.score(states)).max(
            // Waving hands often curl the thumb in.
            smoothstep(0.35, 0.75, states.fingers.iter().copied().fold(1.0, f32::min)),
        );
        let wx = (pts[WRIST].x + pts[PINKY[0]].x + pts[INDEX[0]].x) / 3.0;
        self.wrist.push_back((self.time, wx / palm, open));
        while self.wrist.front().is_some_and(|w| self.time - w.0 > WAVE_WINDOW) {
            self.wrist.pop_front();
        }
        let now = match self.wave_score() {
            Some(k) => Some((Gesture::Wave, k)),
            None => classify(states),
        };
        match (now, self.stable) {
            (Some((g, k)), Some(st)) if st.gesture == g => {
                self.weak_for = 0.0;
                self.candidate = None;
                self.stable = Some(GestureReading { gesture: g, confidence: st.confidence + (k - st.confidence) * 0.3, held: st.held + dt });
            }
            (now, _) => {
                // Starting (or switching to) a gesture: it must hold for the onset time.
                match (now, self.candidate) {
                    (Some((g, _)), Some((c, since))) if c == g => {
                        if self.time - since >= ONSET {
                            self.stable = Some(GestureReading { gesture: g, confidence: now.map_or(0.0, |n| n.1), held: self.time - since });
                            self.candidate = None;
                            self.weak_for = 0.0;
                            return self.stable;
                        }
                    }
                    (Some((g, _)), _) => self.candidate = Some((g, self.time)),
                    (None, _) => self.candidate = None,
                }
                if self.stable.is_some() {
                    self.weak_for += dt;
                    if self.weak_for >= RELEASE {
                        self.stable = None;
                    } else if let Some(st) = &mut self.stable {
                        st.held += dt;
                    }
                }
            }
        }
        self.stable
    }

    /// Waving: an open hand swinging side to side, at least two turns of a quarter palm or
    /// more within the window.
    fn wave_score(&self) -> Option<f32> {
        if self.wrist.len() < 6 || self.wrist.iter().rev().take(4).any(|w| w.2 < 0.4) {
            return None;
        }
        let xs: Vec<f32> = self.wrist.iter().map(|w| w.1).collect();
        // Turning points of the swing, ignoring wobbles smaller than the threshold.
        let min_swing = 0.25;
        let mut turns = 0;
        let mut dir = 0.0f32;
        let mut extreme = xs[0];
        let mut amplitude = 0.0f32;
        for &x in &xs[1..] {
            let d = x - extreme;
            if dir == 0.0 {
                if d.abs() >= min_swing {
                    dir = d.signum();
                    extreme = x;
                }
            } else if d * dir > 0.0 {
                extreme = x;
            } else if -d * dir >= min_swing {
                turns += 1;
                amplitude = amplitude.max(d.abs());
                dir = -dir;
                extreme = x;
            }
        }
        (turns >= 2).then(|| (0.6 + 0.2 * (turns - 2) as f32 + 0.2 * smoothstep(0.3, 0.8, amplitude)).min(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::hand_tracking::landmarks::tests_support::synthetic_hand;
    use crate::face::hand_tracking::landmarks::{FINGERS, RING};
    use crate::face::hand_tracking::Side;

    fn states_for(pts: &[Vec3; HAND_POINTS]) -> FingerStates {
        FingerStates::measure(&HandPose::from_landmarks(pts, Side::Right), pts)
    }

    /// Curl one finger of a hand into the palm (toward the camera for this palm).
    fn curl(pts: &mut [Vec3; HAND_POINTS], idx: [usize; 4]) {
        let base = pts[idx[0]];
        let size = (pts[MIDDLE[0]] - pts[WRIST]).len();
        let seg = [0.45, 0.27, 0.22];
        let mut pos = base;
        let mut ang = 0.0f32;
        for k in 0..3 {
            ang += [1.45, 1.6, 1.0][k];
            pos = pos + Vec3::new(0.0, -ang.cos(), -ang.sin()) * (seg[k] * size);
            pts[idx[k + 1]] = pos;
        }
    }

    /// Fold the thumb across the palm.
    fn tuck_thumb(pts: &mut [Vec3; HAND_POINTS]) {
        let w = pts[WRIST];
        let s = (pts[MIDDLE[0]] - w).len();
        pts[THUMB[1]] = w + Vec3::new(0.3 * s, -0.4 * s, -0.25 * s);
        pts[THUMB[2]] = w + Vec3::new(0.12 * s, -0.6 * s, -0.4 * s);
        pts[THUMB[3]] = w + Vec3::new(-0.05 * s, -0.7 * s, -0.45 * s);
    }

    fn hand() -> [Vec3; HAND_POINTS] {
        synthetic_hand(Vec2::new(300.0, 300.0), 100.0, 0.0)
    }

    #[test]
    fn static_gestures() {
        let open = hand();
        assert_eq!(classify(&states_for(&open)).map(|g| g.0), Some(Gesture::OpenPalm));
        assert_eq!(states_for(&open).count(), 5);

        let mut fist = hand();
        for f in FINGERS {
            curl(&mut fist, f);
        }
        tuck_thumb(&mut fist);
        assert_eq!(classify(&states_for(&fist)).map(|g| g.0), Some(Gesture::Fist), "{:?}", states_for(&fist));
        assert_eq!(states_for(&fist).count(), 0);

        let mut point = hand();
        for f in [MIDDLE, RING, PINKY] {
            curl(&mut point, f);
        }
        tuck_thumb(&mut point);
        assert_eq!(classify(&states_for(&point)).map(|g| g.0), Some(Gesture::Pointing));
        assert_eq!(states_for(&point).count(), 1);

        let mut peace = hand();
        for f in [RING, PINKY] {
            curl(&mut peace, f);
        }
        tuck_thumb(&mut peace);
        assert_eq!(classify(&states_for(&peace)).map(|g| g.0), Some(Gesture::Peace));
        assert_eq!(states_for(&peace).count(), 2);

        // Thumbs up: a fist with the thumb pointing up.
        let mut up = hand();
        for f in FINGERS {
            curl(&mut up, f);
        }
        let w = up[WRIST];
        up[THUMB[1]] = w + Vec3::new(45.0, -45.0, -20.0);
        up[THUMB[2]] = w + Vec3::new(50.0, -80.0, -25.0);
        up[THUMB[3]] = w + Vec3::new(52.0, -110.0, -25.0);
        assert_eq!(classify(&states_for(&up)).map(|g| g.0), Some(Gesture::ThumbsUp), "{:?}", states_for(&up));
        // Turned upside down (a rotation, so still a right hand).
        let down: [Vec3; HAND_POINTS] = up.map(|p| Vec3::new(2.0 * w.x - p.x, 2.0 * w.y - p.y, p.z));
        assert_eq!(classify(&states_for(&down)).map(|g| g.0), Some(Gesture::ThumbsDown));

        // OK: thumb and index tips touching, the other three up.
        let mut ok = hand();
        ok[THUMB[3]] = ok[INDEX[3]] + Vec3::new(4.0, 6.0, 0.0);
        ok[THUMB[2]] = (ok[THUMB[1]] + ok[THUMB[3]]) * 0.5;
        assert_eq!(classify(&states_for(&ok)).map(|g| g.0), Some(Gesture::Ok), "{:?}", states_for(&ok));
    }

    #[test]
    fn a_gesture_must_hold_before_it_counts_and_lingers_briefly() {
        let mut r = GestureRecognizer::new();
        let open = hand();
        let s = states_for(&open);
        assert_eq!(r.update(&s, &open, 0.033), None, "not on the first frame");
        let mut got = None;
        for _ in 0..6 {
            got = r.update(&s, &open, 0.033);
        }
        assert_eq!(got.map(|g| g.gesture), Some(Gesture::OpenPalm));
        // One odd frame does not drop it.
        let mut fist = hand();
        for f in FINGERS {
            curl(&mut fist, f);
        }
        tuck_thumb(&mut fist);
        let fs = states_for(&fist);
        assert_eq!(r.update(&fs, &fist, 0.033).map(|g| g.gesture), Some(Gesture::OpenPalm));
        for _ in 0..10 {
            got = r.update(&fs, &fist, 0.033);
        }
        assert_eq!(got.map(|g| g.gesture), Some(Gesture::Fist));
    }

    #[test]
    fn waving_is_recognized_from_the_swing() {
        let mut r = GestureRecognizer::new();
        let mut got = None;
        for i in 0..45 {
            // An open hand swinging ±0.6 palm lengths at ~2.5 Hz.
            let dx = 60.0 * (i as f32 * 0.033 * 2.5 * std::f32::consts::TAU).sin();
            let pts = synthetic_hand(Vec2::new(300.0 + dx, 300.0), 100.0, 0.0);
            got = r.update(&states_for(&pts), &pts, 0.033);
        }
        assert_eq!(got.map(|g| g.gesture), Some(Gesture::Wave));
        // A still open hand is just an open palm.
        let mut r = GestureRecognizer::new();
        let pts = hand();
        for _ in 0..45 {
            got = r.update(&states_for(&pts), &pts, 0.033);
        }
        assert_eq!(got.map(|g| g.gesture), Some(Gesture::OpenPalm));
    }
}
