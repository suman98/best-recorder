//! Hand and arm kinematics.
//!
//! * [`HandPose::from_landmarks`] turns 21 tracked points into a rig-independent pose: the palm's
//!   orientation (a frame of radial / distal / volar axes) and joint angles for every finger
//!   (spread at the knuckle, flexion at each joint) and the thumb. Angles are what get
//!   retargeted onto the avatar, so its own finger lengths and proportions are kept.
//! * [`finger_chain`] / [`thumb_chain`] are the forward kinematics back from those angles.
//! * [`two_bone_ik`] places an elbow between a shoulder and a wrist target.
//!
//! Space: "body space" is x right, y down, z toward the viewer (the avatar renderer's space).
//! Camera landmarks have z away from the camera, so [`to_body`] flips it. Palm-local
//! coordinates are anatomical and the same for both hands: x toward the thumb (radial), y
//! toward the fingers (distal), z out of the palm (volar). A left hand's frame is therefore the
//! mirror image of a right hand's; [`PalmFrame::from_axes`] takes care of that.

use super::landmarks::{FINGERS, INDEX, MIDDLE, PINKY, RING, THUMB, WRIST};
use super::{Side, HAND_POINTS};
use crate::face::{smoothstep, Vec3};
use std::f32::consts::PI;

/// Camera point (x right, y down, z away from the camera) → body space (z toward the viewer).
pub fn to_body(v: Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, -v.z)
}

fn wrap(a: f32) -> f32 {
    let mut a = a % (2.0 * PI);
    if a > PI {
        a -= 2.0 * PI;
    } else if a < -PI {
        a += 2.0 * PI;
    }
    a
}

fn lerp3(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a + (b - a) * t
}

/// The palm's orientation: unit axes toward the thumb, the fingers and out of the palm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PalmFrame {
    pub radial: Vec3,
    pub distal: Vec3,
    pub volar: Vec3,
}

impl PalmFrame {
    /// A frame from a finger direction and a hint toward the thumb (need not be orthogonal).
    pub fn from_axes(side: Side, radial_hint: Vec3, distal: Vec3) -> PalmFrame {
        let distal = distal.norm();
        let mut radial = radial_hint - distal * radial_hint.dot(distal);
        if radial.len() < 1e-4 {
            // Degenerate hint: any direction across the finger.
            radial = distal.cross(Vec3::new(0.0, 0.0, 1.0));
            if radial.len() < 1e-4 {
                radial = Vec3::new(1.0, 0.0, 0.0);
            }
        }
        let radial = radial.norm();
        // Right hand: volar = distal × radial; the left hand mirrors it.
        let volar = match side {
            Side::Right => distal.cross(radial),
            Side::Left => radial.cross(distal),
        };
        PalmFrame { radial, distal, volar }
    }

    /// Palm-local (radial, distal, volar) → body-space direction.
    pub fn at(&self, l: Vec3) -> Vec3 {
        self.radial * l.x + self.distal * l.y + self.volar * l.z
    }

    /// Body-space direction → palm-local.
    pub fn local(&self, v: Vec3) -> Vec3 {
        Vec3::new(v.dot(self.radial), v.dot(self.distal), v.dot(self.volar))
    }

    /// Blend toward `o` (axes interpolated, then re-orthonormalized).
    pub fn lerp(&self, o: &PalmFrame, t: f32, side: Side) -> PalmFrame {
        let d = lerp3(self.distal, o.distal, t);
        let r = lerp3(self.radial, o.radial, t);
        PalmFrame::from_axes(side, if r.len() > 1e-3 { r } else { o.radial }, if d.len() > 1e-3 { d } else { o.distal })
    }

    /// A relaxed hand hanging at the side: fingers down, palm toward the thigh, thumb forward.
    pub fn hanging(side: Side) -> PalmFrame {
        PalmFrame::from_axes(side, Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 1.0, 0.0))
    }
}

/// One finger: spread at the knuckle (toward the thumb positive) and flexion of the MCP, PIP
/// and DIP joints (toward the palm positive), radians.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FingerAngles {
    pub spread: f32,
    pub flex: [f32; 3],
}

/// The thumb: its metacarpal's direction (spread from the fingers toward the thumb side, lift
/// out of the palm plane = opposition) and the MCP / IP flexion, radians.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ThumbAngles {
    pub spread: f32,
    pub lift: f32,
    pub flex: [f32; 2],
}

impl FingerAngles {
    pub const RELAXED: FingerAngles = FingerAngles { spread: 0.0, flex: [0.25, 0.35, 0.2] };
    pub const STRAIGHT: FingerAngles = FingerAngles { spread: 0.0, flex: [0.0, 0.05, 0.03] };
    pub const CURLED: FingerAngles = FingerAngles { spread: 0.0, flex: [1.45, 1.6, 1.0] };

    pub fn clamped(self) -> FingerAngles {
        FingerAngles {
            spread: self.spread.clamp(-0.45, 0.45),
            flex: [self.flex[0].clamp(-0.4, 1.65), self.flex[1].clamp(-0.1, 1.9), self.flex[2].clamp(-0.15, 1.4)],
        }
    }

    /// How bent the finger is, 0 (straight) .. 1 (curled into the palm).
    pub fn curl(&self) -> f32 {
        smoothstep(0.7, 2.4, self.flex.iter().sum())
    }

    pub fn lerp(&self, o: &FingerAngles, t: f32) -> FingerAngles {
        let m = |a: f32, b: f32| a + (b - a) * t;
        FingerAngles { spread: m(self.spread, o.spread), flex: [m(self.flex[0], o.flex[0]), m(self.flex[1], o.flex[1]), m(self.flex[2], o.flex[2])] }
    }
}

impl ThumbAngles {
    pub const RELAXED: ThumbAngles = ThumbAngles { spread: 0.55, lift: 0.45, flex: [0.25, 0.2] };
    pub const OUT: ThumbAngles = ThumbAngles { spread: 0.75, lift: 0.25, flex: [0.05, 0.05] };
    pub const TUCKED: ThumbAngles = ThumbAngles { spread: 0.25, lift: 0.9, flex: [0.7, 0.6] };

    pub fn clamped(self) -> ThumbAngles {
        ThumbAngles { spread: self.spread.clamp(-0.2, 1.4), lift: self.lift.clamp(-0.4, 1.4), flex: [self.flex[0].clamp(-0.3, 1.2), self.flex[1].clamp(-0.3, 1.4)] }
    }

    pub fn lerp(&self, o: &ThumbAngles, t: f32) -> ThumbAngles {
        let m = |a: f32, b: f32| a + (b - a) * t;
        ThumbAngles { spread: m(self.spread, o.spread), lift: m(self.lift, o.lift), flex: [m(self.flex[0], o.flex[0]), m(self.flex[1], o.flex[1])] }
    }
}

/// The direction the thumb bends in (palm-local): across the palm toward the little finger,
/// and toward the palm, at right angles to the thumb's metacarpal `t`.
fn thumb_flex_dir(t: Vec3) -> Vec3 {
    let want = Vec3::new(-0.6, 0.0, 0.8);
    let d = want - t * want.dot(t);
    if d.len() < 1e-4 {
        Vec3::new(0.0, -1.0, 0.0)
    } else {
        d.norm()
    }
}

/// Angle of `v` in the plane spanned by unit `a` (0) and unit `b` (+90°).
fn plane_angle(v: Vec3, a: Vec3, b: Vec3) -> f32 {
    v.dot(b).atan2(v.dot(a))
}

/// Each finger's resting heading in the palm plane (radians toward the thumb from the palm's
/// distal axis): relaxed fingers fan out a little. Spread is measured from these.
pub const NEUTRAL_HEADING: [f32; 4] = [0.08, 0.0, -0.07, -0.16];

/// Unit heading in the palm plane for an angle toward the thumb.
fn heading(angle: f32) -> Vec3 {
    Vec3::new(angle.sin(), angle.cos(), 0.0)
}

/// A hand's rig-independent pose.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandPose {
    pub side: Side,
    /// Palm orientation in body space.
    pub palm: PalmFrame,
    pub thumb: ThumbAngles,
    /// Index, middle, ring, pinky.
    pub fingers: [FingerAngles; 4],
}

impl HandPose {
    /// A relaxed open hand.
    pub fn relaxed(side: Side) -> HandPose {
        HandPose { side, palm: PalmFrame::hanging(side), thumb: ThumbAngles::RELAXED, fingers: [FingerAngles::RELAXED; 4] }
    }

    /// Pose from camera landmarks (pixels, z away from the camera).
    pub fn from_landmarks(pts: &[Vec3; HAND_POINTS], side: Side) -> HandPose {
        let b: [Vec3; HAND_POINTS] = pts.map(to_body);
        let w = b[WRIST];
        let knuckles = (b[INDEX[0]] + b[RING[0]]) * 0.5;
        let distal = (knuckles + b[MIDDLE[0]]) * 0.5 - w;
        let palm = PalmFrame::from_axes(side, b[INDEX[0]] - b[PINKY[0]], distal);
        let l = |v: Vec3| palm.local(v);
        let volar = Vec3::new(0.0, 0.0, 1.0);

        let fingers = std::array::from_fn(|f| {
            let idx = FINGERS[f];
            let bones = [l(b[idx[1]] - b[idx[0]]), l(b[idx[2]] - b[idx[1]]), l(b[idx[3]] - b[idx[2]])];
            // Spread: the first bone's heading within the palm plane, trusted only when the bone
            // lies mostly in that plane (a bent finger's projection is short and noisy).
            let d1 = bones[0];
            let in_plane = Vec3::new(d1.x, d1.y, 0.0);
            let trust = smoothstep(0.25, 0.6, in_plane.len() / d1.len().max(1e-6));
            let spread = wrap(in_plane.x.atan2(in_plane.y) - NEUTRAL_HEADING[f]) * trust;
            // Flexion: the bones' angles in the finger's bending plane (heading, volar).
            let h = heading(NEUTRAL_HEADING[f] + spread);
            let th: [f32; 3] = bones.map(|v| plane_angle(v, h, volar));
            let flex = [wrap(th[0]), wrap(th[1] - th[0]), wrap(th[2] - th[1])];
            FingerAngles { spread, flex }.clamped()
        });

        let meta = l(b[THUMB[1]] - b[THUMB[0]]).norm();
        let spread = meta.x.atan2(meta.y);
        let lift = meta.z.atan2((meta.x * meta.x + meta.y * meta.y).sqrt());
        let fd = thumb_flex_dir(meta);
        let d1 = l(b[THUMB[2]] - b[THUMB[1]]);
        let d2 = l(b[THUMB[3]] - b[THUMB[2]]);
        let a1 = plane_angle(d1, meta, fd);
        let a2 = plane_angle(d2, meta, fd);
        let thumb = ThumbAngles { spread, lift, flex: [wrap(a1), wrap(a2 - a1)] }.clamped();
        HandPose { side, palm, thumb, fingers }
    }
}

/// Finger `f`'s joints (MCP, PIP, DIP, tip) in palm-local coordinates, from its knuckle `base`
/// and bone lengths.
pub fn finger_chain(f: usize, base: Vec3, a: &FingerAngles, lens: [f32; 3]) -> [Vec3; 4] {
    let dir = heading(NEUTRAL_HEADING[f.min(3)] + a.spread);
    let volar = Vec3::new(0.0, 0.0, 1.0);
    let mut out = [base; 4];
    let mut th = 0.0;
    for k in 0..3 {
        th += a.flex[k];
        out[k + 1] = out[k] + (dir * th.cos() + volar * th.sin()) * lens[k];
    }
    out
}

/// Thumb joints (CMC, MCP, IP, tip) in palm-local coordinates.
pub fn thumb_chain(cmc: Vec3, a: &ThumbAngles, lens: [f32; 3]) -> [Vec3; 4] {
    let (ss, cs) = a.spread.sin_cos();
    let (sl, cl) = a.lift.sin_cos();
    let meta = Vec3::new(ss * cl, cs * cl, sl);
    let fd = thumb_flex_dir(meta);
    let mcp = cmc + meta * lens[0];
    let t1 = a.flex[0];
    let ip = mcp + (meta * t1.cos() + fd * t1.sin()) * lens[1];
    let t2 = t1 + a.flex[1];
    let tip = ip + (meta * t2.cos() + fd * t2.sin()) * lens[2];
    [cmc, mcp, ip, tip]
}

/// Two-bone IK: the elbow and the reached wrist for an arm from `root` toward `target`, with
/// the elbow bending toward `pole`. The wrist stops short of a target out of reach.
pub fn two_bone_ik(root: Vec3, target: Vec3, l1: f32, l2: f32, pole: Vec3) -> (Vec3, Vec3) {
    let d = target - root;
    let len = d.len();
    let dir = if len > 1e-5 { d * (1.0 / len) } else { Vec3::new(0.0, 1.0, 0.0) };
    let dist = len.clamp((l1 - l2).abs() + 1e-3, (l1 + l2) * 0.999);
    let end = root + dir * dist;
    let cos_a = ((l1 * l1 + dist * dist - l2 * l2) / (2.0 * l1 * dist)).clamp(-1.0, 1.0);
    let sin_a = (1.0 - cos_a * cos_a).sqrt();
    let mut p = pole - dir * pole.dot(dir);
    if p.len() < 1e-4 {
        p = dir.cross(Vec3::new(0.0, 0.0, 1.0));
        if p.len() < 1e-4 {
            p = Vec3::new(1.0, 0.0, 0.0);
        }
    }
    let p = p.norm();
    (root + dir * (l1 * cos_a) + p * (l1 * sin_a), end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::hand_tracking::landmarks::tests_support::synthetic_hand;
    use crate::face::Vec2;

    fn close(a: Vec3, b: Vec3, tol: f32) -> bool {
        (a - b).len() < tol
    }

    #[test]
    fn palm_frame_of_a_right_hand_facing_the_camera() {
        let pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 0.0);
        let p = HandPose::from_landmarks(&pts, Side::Right);
        assert!(close(p.palm.distal, Vec3::new(0.0, -1.0, 0.0), 0.1), "fingers up: {:?}", p.palm);
        assert!(close(p.palm.radial, Vec3::new(1.0, 0.0, 0.0), 0.1), "thumb to the image right: {:?}", p.palm);
        assert!(close(p.palm.volar, Vec3::new(0.0, 0.0, 1.0), 0.1), "palm toward the viewer: {:?}", p.palm);
        for f in &p.fingers {
            assert!(f.curl() < 0.1 && f.flex.iter().all(|a| a.abs() < 0.15), "flat fingers: {f:?}");
        }
        // The same picture read as a left hand has its palm away from the viewer (the back of
        // a left hand looks like this).
        let l = HandPose::from_landmarks(&pts, Side::Left);
        assert!(close(l.palm.volar, Vec3::new(0.0, 0.0, -1.0), 0.1));
    }

    #[test]
    fn curled_fingers_measure_as_flexed() {
        let pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 1.0);
        let p = HandPose::from_landmarks(&pts, Side::Right);
        for f in &p.fingers {
            assert!((f.flex[0] - 1.2).abs() < 0.1 && (f.flex[1] - 1.4).abs() < 0.1 && (f.flex[2] - 0.9).abs() < 0.1, "{f:?}");
            assert!(f.curl() > 0.95);
        }
        let half = HandPose::from_landmarks(&synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 0.5), Side::Right);
        assert!(half.fingers.iter().all(|f| (f.flex[1] - 0.7).abs() < 0.1));
    }

    #[test]
    fn angles_rebuild_the_tracked_hand() {
        // Forward kinematics from the measured angles, with the measured bone lengths, puts
        // the joints back where they were tracked.
        for curl in [0.0, 0.4, 0.9] {
            let pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, curl);
            let p = HandPose::from_landmarks(&pts, Side::Right);
            let b = pts.map(to_body);
            for (f, idx) in FINGERS.iter().enumerate() {
                let base = p.palm.local(b[idx[0]] - b[WRIST]);
                let lens = [(b[idx[1]] - b[idx[0]]).len(), (b[idx[2]] - b[idx[1]]).len(), (b[idx[3]] - b[idx[2]]).len()];
                let chain = finger_chain(f, base, &p.fingers[f], lens);
                let tip = b[WRIST] + p.palm.at(chain[3]);
                assert!(close(tip, b[idx[3]], 4.0), "curl {curl} finger {f}: {tip:?} vs {:?}", b[idx[3]]);
            }
            let cmc = p.palm.local(b[THUMB[0]] - b[WRIST]);
            let lens = [(b[THUMB[1]] - b[THUMB[0]]).len(), (b[THUMB[2]] - b[THUMB[1]]).len(), (b[THUMB[3]] - b[THUMB[2]]).len()];
            let chain = thumb_chain(cmc, &p.thumb, lens);
            let tip = b[WRIST] + p.palm.at(chain[3]);
            assert!(close(tip, b[THUMB[3]], 6.0), "thumb: {tip:?} vs {:?}", b[THUMB[3]]);
        }
    }

    #[test]
    fn spread_is_positive_toward_the_thumb() {
        let mut pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 0.0);
        let before = HandPose::from_landmarks(&pts, Side::Right);
        // Swing the index finger toward the thumb (image right for this right hand).
        let base = pts[INDEX[0]];
        for k in 1..4 {
            let d = pts[INDEX[k]] - base;
            let r = Vec2::new(d.x, d.y).rotate(0.3);
            pts[INDEX[k]] = Vec3::new(base.x + r.x, base.y + r.y, pts[INDEX[k]].z);
        }
        let p = HandPose::from_landmarks(&pts, Side::Right);
        assert!((p.fingers[0].spread - before.fingers[0].spread - 0.3).abs() < 0.03, "{:?}", p.fingers[0]);
        assert!((p.fingers[1].spread - before.fingers[1].spread).abs() < 1e-4);
    }

    #[test]
    fn mirrored_left_hand_gets_the_same_angles() {
        let pts = synthetic_hand(Vec2::new(200.0, 300.0), 100.0, 0.6);
        let mirrored = pts.map(|p| Vec3::new(400.0 - p.x, p.y, p.z));
        let r = HandPose::from_landmarks(&pts, Side::Right);
        let l = HandPose::from_landmarks(&mirrored, Side::Left);
        for f in 0..4 {
            for k in 0..3 {
                assert!((r.fingers[f].flex[k] - l.fingers[f].flex[k]).abs() < 1e-3);
            }
            assert!((r.fingers[f].spread - l.fingers[f].spread).abs() < 1e-3);
        }
        assert!((r.thumb.spread - l.thumb.spread).abs() < 1e-3 && (r.thumb.lift - l.thumb.lift).abs() < 1e-3);
        assert!(close(l.palm.volar, r.palm.volar, 1e-3), "both palms face the viewer");
        assert!(close(l.palm.radial, Vec3::new(-r.palm.radial.x, r.palm.radial.y, r.palm.radial.z), 1e-3));
    }

    #[test]
    fn two_bone_ik_keeps_bone_lengths_and_bends_toward_the_pole() {
        let root = Vec3::new(0.0, 0.0, 0.0);
        let (elbow, wrist) = two_bone_ik(root, Vec3::new(0.0, 3.0, 0.0), 2.3, 2.1, Vec3::new(1.0, 0.0, 0.0));
        assert!(((elbow - root).len() - 2.3).abs() < 1e-3 && ((wrist - elbow).len() - 2.1).abs() < 1e-3);
        assert!(elbow.x > 1.0, "elbow out toward the pole: {elbow:?}");
        assert!(close(wrist, Vec3::new(0.0, 3.0, 0.0), 1e-3));
        // Out of reach: the arm straightens toward the target.
        let (e2, w2) = two_bone_ik(root, Vec3::new(0.0, 10.0, 0.0), 2.3, 2.1, Vec3::new(1.0, 0.0, 0.0));
        assert!(w2.y > 4.3 && w2.y < 4.4 && e2.x.abs() < 0.2, "{e2:?} {w2:?}");
    }

    #[test]
    fn hanging_hands_face_the_thighs() {
        // The right arm hangs on the image left, so its palm faces +x; the left mirrors it.
        assert!(close(PalmFrame::hanging(Side::Right).volar, Vec3::new(1.0, 0.0, 0.0), 1e-4));
        assert!(close(PalmFrame::hanging(Side::Left).volar, Vec3::new(-1.0, 0.0, 0.0), 1e-4));
    }
}
