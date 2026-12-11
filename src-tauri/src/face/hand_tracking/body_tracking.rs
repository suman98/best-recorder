//! Upper-body pose for the avatar: shoulders, torso lean and turn, and elbow hints for the arm
//! IK.
//!
//! Today the body is *estimated* ([`EstimatedBody`]): the torso turns and leans a little with
//! the head, and each shoulder shrugs when its hand is raised high and comes forward when the
//! hand reaches toward the camera, so the avatar never stands stiff while its arms move.
//!
//! The architecture is ready for real body tracking: a [`PoseEngine`] (for example MediaPipe
//! Pose Landmarker, 33 points, which runs through the same tract/ONNX path as the face and hand
//! models) produces a [`PoseObservation`]; [`upper_body_from_pose`] turns it into the same
//! [`UpperBody`] the renderer already consumes, including measured elbow positions that
//! replace the IK's guessed elbow direction. Swapping the estimator is all it takes.

use super::Side;
use crate::face::{smoothstep, Vec2, Vec3};
use crate::frame::Frame;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BodySource {
    /// Inferred from the head and hands.
    #[default]
    Estimated,
    /// Measured by a body tracker (set by [`upper_body_from_pose`], once a pose engine ships).
    #[allow(dead_code)]
    Tracked,
}

/// The avatar's upper body this frame (body space: head units around the head center, x
/// right, y down, z toward the viewer). Index 0 is the subject's left side, 1 the right
/// (as [`Side::index`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UpperBody {
    /// Shoulder joints moved from their rest positions (shrugs, reaching forward).
    pub shoulder_offset: [Vec3; 2],
    /// Torso roll (radians, clockwise on screen positive).
    pub lean: f32,
    /// Torso turn (radians, toward the image right positive).
    pub twist: f32,
    /// Elbows measured by a body tracker, relative to their shoulders.
    pub elbow_hint: [Option<Vec3>; 2],
    pub source: BodySource,
}

impl Default for UpperBody {
    fn default() -> Self {
        Self { shoulder_offset: [Vec3::default(); 2], lean: 0.0, twist: 0.0, elbow_hint: [None; 2], source: BodySource::Estimated }
    }
}

/// What an estimator knows this frame.
#[derive(Debug, Clone, Copy)]
pub struct BodyInput {
    /// Head angles (radians).
    pub yaw: f32,
    #[allow(dead_code)] // for estimators that lean the torso with a nod
    pub pitch: f32,
    pub roll: f32,
    /// Each wrist relative to its rest shoulder (body space), when its hand is up.
    pub wrists: [Option<Vec3>; 2],
    /// How much each arm is driven by a tracked hand (0..1).
    pub raised: [f32; 2],
}

pub trait BodyEstimator: Send {
    #[allow(dead_code)]
    fn name(&self) -> &'static str;
    fn estimate(&mut self, input: &BodyInput, dt: f32) -> UpperBody;
    fn reset(&mut self);
}

/// Upper body inferred from the head pose and the hands.
#[derive(Debug, Default)]
pub struct EstimatedBody {
    state: Option<UpperBody>,
}

impl EstimatedBody {
    pub fn new() -> Self {
        Self::default()
    }

    /// The pose this estimator aims for (before smoothing).
    pub fn target(input: &BodyInput) -> UpperBody {
        let mut shoulder_offset = [Vec3::default(); 2];
        let mut reach_twist = 0.0;
        for side in Side::BOTH {
            let i = side.index();
            let Some(w) = input.wrists[i] else { continue };
            let k = input.raised[i];
            let sign = side.sign();
            // Hand above the shoulder: shrug up to a fifth of a head. Reaching toward the
            // camera brings the shoulder forward; reaching across the body brings it in.
            let up = smoothstep(1.2, -1.6, w.y) * 0.2;
            let fwd = smoothstep(1.0, 3.2, w.z) * 0.18;
            let across = smoothstep(0.0, 2.0, -sign * w.x) * 0.12;
            shoulder_offset[i] = Vec3::new(-sign * across, -up, fwd) * k;
            // The torso turns a little away from a hand reaching forward.
            reach_twist += sign * fwd * 0.35 * k;
        }
        UpperBody {
            shoulder_offset,
            lean: input.roll * 0.3,
            twist: (input.yaw * 0.28 + reach_twist).clamp(-0.35, 0.35),
            elbow_hint: [None; 2],
            source: BodySource::Estimated,
        }
    }
}

impl BodyEstimator for EstimatedBody {
    fn name(&self) -> &'static str {
        "estimated"
    }

    fn estimate(&mut self, input: &BodyInput, dt: f32) -> UpperBody {
        let target = Self::target(input);
        let k = 1.0 - (-dt.max(0.0) * 7.0).exp();
        let next = match self.state {
            None => target,
            Some(s) => UpperBody {
                shoulder_offset: std::array::from_fn(|i| s.shoulder_offset[i] + (target.shoulder_offset[i] - s.shoulder_offset[i]) * k),
                lean: s.lean + (target.lean - s.lean) * k,
                twist: s.twist + (target.twist - s.twist) * k,
                ..target
            },
        };
        self.state = Some(next);
        next
    }

    fn reset(&mut self) {
        self.state = None;
    }
}

// ------------------------------------------------------------------ future: body tracking
//
// The seam for a body landmark engine: not used until one ships (see the module docs).

/// MediaPipe Pose (33-point) indices of the upper body. "Left" is the subject's left.
#[allow(dead_code)]
pub mod pose_points {
    pub const NOSE: usize = 0;
    pub const LEFT_SHOULDER: usize = 11;
    pub const RIGHT_SHOULDER: usize = 12;
    pub const LEFT_ELBOW: usize = 13;
    pub const RIGHT_ELBOW: usize = 14;
    pub const LEFT_WRIST: usize = 15;
    pub const RIGHT_WRIST: usize = 16;
    pub const LEFT_HIP: usize = 23;
    pub const RIGHT_HIP: usize = 24;
    pub const COUNT: usize = 33;
}

/// One body-pose result: points in frame pixels (z in the same scale, away from the camera
/// positive) with per-point visibility (0..1).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
pub struct PoseObservation {
    pub points: Vec<Vec3>,
    pub visibility: Vec<f32>,
    pub score: f32,
}

/// A body landmark engine (not shipped yet; see the module docs).
#[allow(dead_code)]
pub trait PoseEngine: Send {
    fn name(&self) -> &'static str;
    fn detect(&mut self, frame: &Frame) -> Option<PoseObservation>;
    fn reset(&mut self);
}

/// Upper body from body landmarks. `head` is the face center in the frame and `unit` the
/// pixels per head unit; `rest` the avatar-independent rest shoulders (left, right) in body
/// space. Points below 0.5 visibility are ignored.
#[allow(dead_code)]
pub fn upper_body_from_pose(obs: &PoseObservation, head: Vec2, unit: f32, rest: [Vec3; 2]) -> Option<UpperBody> {
    use pose_points as P;
    if obs.points.len() < P::COUNT || unit <= 0.0 {
        return None;
    }
    let seen = |i: usize| obs.visibility.get(i).copied().unwrap_or(0.0) >= 0.5;
    let body = |i: usize| {
        let p = obs.points[i];
        Vec3::new((p.x - head.x) / unit, (p.y - head.y) / unit, -p.z / unit)
    };
    let (ls, rs) = (P::LEFT_SHOULDER, P::RIGHT_SHOULDER);
    if !seen(ls) || !seen(rs) {
        return None;
    }
    let shoulders = [body(ls), body(rs)];
    // The subject's right shoulder is on the image left.
    let across = shoulders[0] - shoulders[1];
    let lean = across.y.atan2(across.x);
    let twist = (-across.z).atan2(across.x);
    let elbows = [P::LEFT_ELBOW, P::RIGHT_ELBOW];
    Some(UpperBody {
        shoulder_offset: [shoulders[0] - rest[0], shoulders[1] - rest[1]],
        lean,
        twist,
        elbow_hint: std::array::from_fn(|i| seen(elbows[i]).then(|| body(elbows[i]) - shoulders[i])),
        source: BodySource::Tracked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> BodyInput {
        BodyInput { yaw: 0.0, pitch: 0.0, roll: 0.0, wrists: [None; 2], raised: [0.0; 2] }
    }

    #[test]
    fn a_raised_hand_shrugs_its_shoulder() {
        let rest = EstimatedBody::target(&input());
        assert_eq!(rest.shoulder_offset, [Vec3::default(); 2]);
        let mut i = input();
        // Right hand above its shoulder.
        i.wrists[Side::Right.index()] = Some(Vec3::new(0.0, -2.0, 0.5));
        i.raised[Side::Right.index()] = 1.0;
        let b = EstimatedBody::target(&i);
        assert!(b.shoulder_offset[Side::Right.index()].y < -0.15, "{b:?}");
        assert_eq!(b.shoulder_offset[Side::Left.index()], Vec3::default());
        // Smoothed: the first estimate is the target, later ones ease toward a new one.
        let mut e = EstimatedBody::new();
        assert_eq!(e.estimate(&i, 0.033), b);
        let half = e.estimate(&input(), 0.033);
        assert!(half.shoulder_offset[Side::Right.index()].y < 0.0 && half.shoulder_offset[Side::Right.index()].y > b.shoulder_offset[Side::Right.index()].y);
    }

    #[test]
    fn the_torso_follows_the_head_a_little() {
        let b = EstimatedBody::target(&BodyInput { yaw: 0.6, roll: 0.3, ..input() });
        assert!((b.twist - 0.168).abs() < 1e-3 && (b.lean - 0.09).abs() < 1e-3, "{b:?}");
    }

    #[test]
    fn pose_landmarks_map_to_the_upper_body() {
        use pose_points as P;
        let mut points = vec![Vec3::default(); P::COUNT];
        let mut visibility = vec![0.0; P::COUNT];
        // Head at (320, 200), 50 px per head unit; shoulders level, 1.7 units out, 1.8 down.
        points[P::RIGHT_SHOULDER] = Vec3::new(320.0 - 85.0, 290.0, 0.0);
        points[P::LEFT_SHOULDER] = Vec3::new(320.0 + 85.0, 290.0, 0.0);
        points[P::RIGHT_ELBOW] = Vec3::new(320.0 - 100.0, 400.0, 0.0);
        for i in [P::RIGHT_SHOULDER, P::LEFT_SHOULDER, P::RIGHT_ELBOW] {
            visibility[i] = 0.9;
        }
        let rest = [Vec3::new(1.7, 1.8, 0.0), Vec3::new(-1.7, 1.8, 0.0)];
        let b = upper_body_from_pose(&PoseObservation { points, visibility, score: 0.9 }, Vec2::new(320.0, 200.0), 50.0, rest).expect("body");
        assert_eq!(b.source, BodySource::Tracked);
        assert!(b.lean.abs() < 1e-4 && b.twist.abs() < 1e-4);
        assert!(b.shoulder_offset.iter().all(|o| o.len() < 1e-4), "{b:?}");
        let e = b.elbow_hint[Side::Right.index()].expect("right elbow seen");
        assert!((e.y - 2.2).abs() < 1e-3 && e.x < 0.0);
        assert!(b.elbow_hint[Side::Left.index()].is_none(), "left elbow not visible");
    }
}
