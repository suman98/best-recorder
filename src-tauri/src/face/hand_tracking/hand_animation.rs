//! Avatar arm and hand animation: tracked hands retargeted onto the avatar's own skeleton.
//!
//! * [`ArmRig`] is the avatar's arm and hand skeleton: bone lengths, thickness and hand
//!   proportions from its species, style and build, attached at the drawn shoulders.
//! * [`HandAnimator`] turns tracked hands into [`ArmTarget`]s every frame: the wrist position
//!   (relative to the head, with depth from the hand's apparent size, then rescaled from a
//!   human arm to the avatar's arm), the palm orientation and every finger joint angle. Targets
//!   move through springs (style and smoothing set how snappy), a recognized gesture pulls the
//!   fingers toward its clean shape, and a hand that leaves the picture is held briefly and
//!   then eases back to a relaxed arm at the side (with a little breathing sway).
//! * [`pose_arm`] solves the elbow with two-bone IK and the fingers with forward kinematics:
//!   the [`ArmSkeleton`] the renderer draws.
//!
//! Positions are in body space: head units around the head center, x right, y down, z toward
//! the viewer.

use super::body_tracking::{BodyEstimator, BodyInput, EstimatedBody, UpperBody};
use super::gesture::{Gesture, GestureReading};
use super::kinematics::{finger_chain, thumb_chain, two_bone_ik, FingerAngles, PalmFrame, ThumbAngles};
use super::landmarks::palm_length;
use super::{HandSettings, HandStyle, Side, TrackedHand};
use crate::face::avatar::{body_metrics, Avatar, AvatarStyle, Build, Outfit, Species};
use crate::face::{smoothstep, AvatarPlacement, Vec2, Vec3};

/// The avatar renderer's perspective distance (head units), shared with the head.
pub const VIEW_DISTANCE: f32 = 6.0;
/// A real palm (wrist to middle knuckle) in head units (half a head ≈ 11.5 cm).
const REAL_PALM: f32 = 0.82;
/// A real person's right shoulder joint relative to the head center, and arm length.
const REAL_SHOULDER: Vec3 = Vec3::new(-1.65, 1.85, -0.25);
const REAL_ARM: f32 = 4.6;
/// Seconds a lost hand is held before the arm starts back to rest.
const HOLD: f32 = 0.35;

/// Knuckles (index, middle, ring, pinky) in palm-local head units.
pub const KNUCKLES: [Vec3; 4] = [Vec3::new(0.24, 0.78, 0.0), Vec3::new(0.075, 0.81, 0.0), Vec3::new(-0.085, 0.77, 0.0), Vec3::new(-0.225, 0.69, 0.0)];
pub const FINGER_LENGTHS: [[f32; 3]; 4] = [[0.36, 0.21, 0.17], [0.4, 0.25, 0.18], [0.37, 0.23, 0.17], [0.29, 0.17, 0.15]];
pub const FINGER_RADII: [f32; 4] = [0.078, 0.081, 0.076, 0.066];
pub const THUMB_BASE: Vec3 = Vec3::new(0.2, 0.16, 0.05);
pub const THUMB_LENGTHS: [f32; 3] = [0.38, 0.27, 0.23];
pub const THUMB_RADIUS: f32 = 0.094;
/// Palm outline (palm-local): wrist on the little-finger side, around to the thumb side.
const PALM_OUTLINE: [Vec3; 9] = [
    Vec3::new(-0.19, 0.0, 0.0),
    Vec3::new(-0.27, 0.32, 0.0),
    Vec3::new(-0.27, 0.66, 0.0),
    Vec3::new(-0.085, 0.8, 0.0),
    Vec3::new(0.075, 0.84, 0.0),
    Vec3::new(0.29, 0.79, 0.0),
    Vec3::new(0.3, 0.5, 0.0),
    Vec3::new(0.26, 0.2, 0.0),
    Vec3::new(0.18, 0.0, 0.0),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandKind {
    Human,
    /// Short, thick digits with pads (cat, fox, bear).
    Paw,
    /// Jointed metal segments.
    Robot,
    /// Long, slender digits.
    Alien,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sleeve {
    Long,
    Short,
    Bare,
}

/// The avatar's arm skeleton and hand proportions (head units).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArmRig {
    pub upper: f32,
    pub fore: f32,
    pub upper_r: f32,
    pub fore_r: f32,
    pub wrist_r: f32,
    /// Hand size relative to the canonical hand.
    pub hand: f32,
    pub finger_len: f32,
    pub finger_w: f32,
    pub kind: HandKind,
    pub sleeve: Sleeve,
    /// The right shoulder joint at rest (the left mirrors it).
    pub shoulder: Vec3,
}

impl ArmRig {
    pub fn for_avatar(a: &Avatar) -> ArmRig {
        let m = body_metrics(a);
        let chibi = a.style == AvatarStyle::Chibi;
        let (len, thick) = match a.species {
            Species::Robot => (1.0, 1.05),
            Species::Bear => (0.88, 1.25),
            Species::Cat | Species::Fox => (0.9, 1.05),
            Species::Alien => (1.06, 0.82),
            Species::Human => match a.build {
                Build::Masculine => (1.0, 1.12),
                Build::Feminine => (0.97, 0.9),
                Build::Neutral => (1.0, 1.0),
            },
        };
        let (len, thick) = if chibi { (len * 0.62, thick * 0.92) } else { (len, thick) };
        let kind = match a.species {
            Species::Cat | Species::Fox | Species::Bear => HandKind::Paw,
            Species::Robot => HandKind::Robot,
            Species::Alien => HandKind::Alien,
            Species::Human => HandKind::Human,
        };
        let (finger_len, finger_w) = match kind {
            HandKind::Paw => (0.62, 1.35),
            HandKind::Robot => (1.0, 1.1),
            HandKind::Alien => (1.25, 0.8),
            HandKind::Human => (1.0, 1.0),
        };
        let sleeve = match (a.species, a.outfit) {
            (Species::Robot, _) => Sleeve::Long,
            (_, Outfit::Tee) => Sleeve::Short,
            (_, Outfit::Dress) => Sleeve::Bare,
            _ => Sleeve::Long,
        };
        ArmRig {
            upper: 2.25 * len,
            fore: 2.05 * len,
            upper_r: 0.36 * thick,
            fore_r: 0.29 * thick,
            wrist_r: 0.2 * thick,
            hand: if chibi { 0.82 } else { 1.0 } * if a.species == Species::Bear { 1.1 } else { 1.0 },
            finger_len,
            finger_w,
            kind,
            sleeve,
            shoulder: Vec3::new(-m.shoulder_w * 0.86, m.shoulder_y + 0.32, -0.15),
        }
    }

    pub fn reach(&self) -> f32 {
        self.upper + self.fore
    }

    /// The rest shoulder joint of `side`.
    pub fn shoulder(&self, side: Side) -> Vec3 {
        Vec3::new(self.shoulder.x * -side.sign(), self.shoulder.y, self.shoulder.z)
    }
}

/// What one arm should do this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArmTarget {
    pub side: Side,
    /// Wrist target (body space).
    pub wrist: Vec3,
    pub palm: PalmFrame,
    pub thumb: ThumbAngles,
    pub fingers: [FingerAngles; 4],
    /// Direction the elbow bends toward.
    pub pole: Vec3,
    /// Hand size (1 = the rig's own).
    pub scale: f32,
    /// How much a tracked hand drives the arm (0 = resting).
    pub weight: f32,
    /// Only the hand is drawn, at the wrist (Face placement: the real arm shows).
    pub hand_only: bool,
}

/// Both arms and the upper body, as the renderer takes them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AvatarHands {
    /// Left, right (as [`Side::index`]).
    pub arms: [ArmTarget; 2],
    pub body: UpperBody,
    pub rig: ArmRig,
}

/// A posed arm, ready to draw (body space).
#[derive(Debug, Clone, PartialEq)]
pub struct ArmSkeleton {
    pub side: Side,
    pub shoulder: Vec3,
    pub elbow: Vec3,
    pub wrist: Vec3,
    pub palm: PalmFrame,
    /// Hand scale in head units per canonical unit.
    pub scale: f32,
    /// CMC, MCP, IP, tip.
    pub thumb: [Vec3; 4],
    /// Index, middle, ring, pinky: MCP, PIP, DIP, tip.
    pub fingers: [[Vec3; 4]; 4],
    pub palm_outline: Vec<Vec3>,
    pub hand_only: bool,
    pub weight: f32,
}

/// Solve one arm: IK for the elbow (unless only the hand shows), FK for the fingers.
pub fn pose_arm(rig: &ArmRig, shoulder: Vec3, t: &ArmTarget, elbow_hint: Option<Vec3>) -> ArmSkeleton {
    let (elbow, wrist) = if t.hand_only {
        (t.wrist, t.wrist)
    } else {
        // A measured elbow (body tracking) is the best pole there is.
        let pole = elbow_hint.filter(|e| e.len() > 1e-3).unwrap_or(t.pole);
        two_bone_ik(shoulder, t.wrist, rig.upper, rig.fore, pole)
    };
    let s = t.scale * rig.hand;
    let at = |l: Vec3| wrist + t.palm.at(l * s);
    let paw = rig.kind == HandKind::Paw;
    let fingers = std::array::from_fn(|f| {
        let base = if paw { Vec3::new(KNUCKLES[f].x * 1.1, KNUCKLES[f].y * 0.9, 0.0) } else { KNUCKLES[f] };
        let lens = FINGER_LENGTHS[f].map(|l| l * rig.finger_len);
        finger_chain(f, base, &t.fingers[f], lens).map(at)
    });
    let thumb = thumb_chain(THUMB_BASE, &t.thumb, THUMB_LENGTHS.map(|l| l * rig.finger_len.max(0.75))).map(at);
    ArmSkeleton {
        side: t.side,
        shoulder,
        elbow,
        wrist,
        palm: t.palm,
        scale: s,
        thumb,
        fingers,
        palm_outline: PALM_OUTLINE.iter().map(|p| at(if paw { Vec3::new(p.x * 1.1, p.y * 0.9, 0.0) } else { *p })).collect(),
        hand_only: t.hand_only,
        weight: t.weight,
    }
}

// ------------------------------------------------------------------ animation

struct StyleParams {
    /// Wrist spring frequency (rad/s) and damping ratio.
    omega: f32,
    zeta: f32,
    /// Palm / finger smoothing rate (1/s).
    rate: f32,
    /// How strongly a recognized gesture shapes the fingers (0..1).
    snap: f32,
    /// Movement amplitude.
    amp: f32,
}

fn style(s: HandStyle) -> StyleParams {
    match s {
        HandStyle::Natural => StyleParams { omega: 20.0, zeta: 1.0, rate: 24.0, snap: 0.35, amp: 1.0 },
        // Bigger, bouncier moves and crisper gestures.
        HandStyle::Expressive => StyleParams { omega: 24.0, zeta: 0.62, rate: 30.0, snap: 0.65, amp: 1.2 },
        HandStyle::Calm => StyleParams { omega: 10.0, zeta: 1.0, rate: 12.0, snap: 0.25, amp: 0.8 },
    }
}

/// The clean finger shape of a gesture (`None` for gestures that do not shape the fingers).
pub fn gesture_shape(g: Gesture) -> Option<(ThumbAngles, [FingerAngles; 4])> {
    let s = FingerAngles::STRAIGHT;
    let c = FingerAngles::CURLED;
    let spread = |a: FingerAngles, by: f32| FingerAngles { spread: by, ..a };
    let open = [spread(s, 0.08), s, spread(s, -0.06), spread(s, -0.14)];
    Some(match g {
        Gesture::OpenPalm | Gesture::Wave => (ThumbAngles::OUT, open),
        Gesture::Fist => (ThumbAngles::TUCKED, [c; 4]),
        Gesture::ThumbsUp | Gesture::ThumbsDown => (ThumbAngles { spread: 1.0, lift: 0.1, flex: [0.0, 0.0] }, [c; 4]),
        Gesture::Pointing => (ThumbAngles::TUCKED, [s, c, c, c]),
        Gesture::Peace => (ThumbAngles::TUCKED, [spread(s, 0.16), spread(s, -0.12), c, c]),
        Gesture::RockOn => (ThumbAngles::TUCKED, [s, c, c, spread(s, -0.1)]),
        Gesture::CallMe => (ThumbAngles::OUT, [c, c, c, spread(s, -0.25)]),
        Gesture::Ok => (ThumbAngles { spread: 0.35, lift: 0.75, flex: [0.35, 0.35] }, [FingerAngles { spread: 0.0, flex: [0.75, 0.95, 0.55] }, spread(s, 0.02), spread(s, -0.08), spread(s, -0.18)]),
        Gesture::Pinch => return None,
    })
}

/// One arm's animation state.
#[derive(Debug, Clone, Copy)]
struct SideAnim {
    weight: f32,
    wrist: Vec3,
    vel: Vec3,
    palm: PalmFrame,
    thumb: ThumbAngles,
    fingers: [FingerAngles; 4],
    scale: f32,
    /// The last target built from a live hand (held while the hand is briefly lost).
    tracked: Option<TrackedTarget>,
}

#[derive(Debug, Clone, Copy)]
struct TrackedTarget {
    wrist: Vec3,
    palm: PalmFrame,
    thumb: ThumbAngles,
    fingers: [FingerAngles; 4],
    scale: f32,
}

/// What the animator gets each frame.
pub struct AnimInput<'a> {
    pub hands: &'a [Option<TrackedHand>; 2],
    /// Face center and pixels per head unit in the camera frame (`None`: no face yet).
    pub face: Option<(Vec2, f32)>,
    pub frame: (u32, u32),
    pub placement: AvatarPlacement,
    /// Where the avatar's head is drawn: center and pixels per head unit.
    pub head: (Vec2, f32),
    /// Head yaw, pitch, roll (radians).
    pub head_angles: (f32, f32, f32),
    pub rig: &'a ArmRig,
    pub settings: &'a HandSettings,
    pub dt: f32,
    pub time: f32,
    /// Seconds from the hands' camera frame to this one (for prediction).
    pub lag: f32,
}

/// Drives the avatar's arms from tracked hands.
pub struct HandAnimator {
    sides: [Option<SideAnim>; 2],
    body: Box<dyn BodyEstimator>,
}

impl Default for HandAnimator {
    fn default() -> Self {
        Self::new()
    }
}

/// A relaxed arm hanging at the side, swaying with the breath.
fn rest(rig: &ArmRig, side: Side, time: f32) -> TrackedTarget {
    let sign = side.sign();
    let phase = if side == Side::Left { 0.0 } else { 1.3 };
    let sway = (time * 1.1 + phase).sin() * 0.05;
    let s = rig.shoulder(side);
    TrackedTarget {
        wrist: s + Vec3::new(sign * 0.12, rig.reach() * 0.93, 0.3 + sway),
        palm: PalmFrame::hanging(side),
        thumb: ThumbAngles::RELAXED,
        fingers: [FingerAngles::RELAXED; 4],
        scale: 1.0,
    }
}

impl HandAnimator {
    pub fn new() -> Self {
        Self { sides: [None, None], body: Box::new(EstimatedBody::new()) }
    }

    pub fn reset(&mut self) {
        self.sides = [None, None];
        self.body.reset();
    }

    /// The target a live tracked hand asks for.
    fn tracked_target(inp: &AnimInput, hand: &TrackedHand, sp: &StyleParams) -> TrackedTarget {
        let (w, h) = (inp.frame.0 as f32, inp.frame.1 as f32);
        let (face_c, unit) = inp.face.unwrap_or((Vec2::new(w * 0.5, h * 0.42), h * 0.2));
        let unit = unit.max(1.0);
        let wrist_px = hand.landmarks[0].xy() + hand.velocity * inp.lag.clamp(0.0, 0.1);
        // Depth from the hand's size: a hand twice as big as one at the head's distance is
        // halfway to the camera.
        let palm_px = palm_length(&hand.landmarks);
        let k = ((palm_px / unit) / REAL_PALM).clamp(0.45, 3.0);
        let z = (VIEW_DISTANCE * (1.0 - 1.0 / k)).clamp(-1.5, 2.6);
        let side = hand.side;
        let (wrist, scale) = if inp.placement == AvatarPlacement::Face {
            // Over the real hand, at its size.
            let (hc, hr) = (inp.head.0, inp.head.1.max(1.0));
            let off = (wrist_px - hc) * (1.0 / (hr * k));
            let canonical = KNUCKLES[1].len() * inp.rig.hand;
            (Vec3::new(off.x, off.y, z), (palm_px / (canonical * k * hr)).clamp(0.2, 5.0))
        } else {
            // Relative to the head, then from a human arm onto the avatar's.
            let off = (wrist_px - face_c) * (1.0 / (unit * k));
            let user = Vec3::new(off.x, off.y, z);
            let su = Vec3::new(REAL_SHOULDER.x * -side.sign(), REAL_SHOULDER.y, REAL_SHOULDER.z);
            let sa = inp.rig.shoulder(side);
            let reach = inp.rig.reach();
            let t = sa + (user - su) * (reach / REAL_ARM);
            let neutral = sa + Vec3::new(-side.sign() * 0.3, reach * 0.55, reach * 0.3);
            let amp = sp.amp * inp.settings.intensity;
            (neutral + (t - neutral) * amp, 1.0)
        };
        let mut thumb = hand.pose.thumb;
        let mut fingers = hand.pose.fingers;
        if let Some(GestureReading { gesture, confidence, .. }) = hand.gesture.filter(|_| inp.settings.gestures) {
            let k = (sp.snap * confidence).clamp(0.0, 1.0);
            if let Some((t, f)) = gesture_shape(gesture) {
                thumb = thumb.lerp(&t, k);
                for i in 0..4 {
                    fingers[i] = fingers[i].lerp(&f[i], k);
                }
            } else if gesture == Gesture::Pinch {
                // Bring the thumb and index together, leave the rest as tracked.
                thumb = thumb.lerp(&ThumbAngles { spread: 0.35, lift: 0.7, flex: [0.3, 0.3] }, k);
                fingers[0] = fingers[0].lerp(&FingerAngles { spread: 0.0, flex: [0.6, 0.7, 0.45] }, k);
            }
        }
        TrackedTarget { wrist, palm: hand.pose.palm, thumb, fingers, scale }
    }

    pub fn update(&mut self, inp: &AnimInput) -> AvatarHands {
        let sp = style(inp.settings.style);
        let dt = inp.dt.clamp(0.0, 0.1);
        let speed = 1.5 + (0.5 - 1.5) * inp.settings.smoothing.clamp(0.0, 1.0);
        let (omega, rate) = (sp.omega * speed, sp.rate * speed);
        let hand_only = inp.placement == AvatarPlacement::Face;
        let mut arms: [Option<ArmTarget>; 2] = [None, None];
        for side in Side::BOTH {
            let i = side.index();
            let rest = rest(inp.rig, side, inp.time);
            let hand = inp.hands[i].as_ref().filter(|_| inp.settings.wants(side));
            let mut st = self.sides[i].unwrap_or(SideAnim {
                weight: 0.0,
                wrist: rest.wrist,
                vel: Vec3::default(),
                palm: rest.palm,
                thumb: rest.thumb,
                fingers: rest.fingers,
                scale: 1.0,
                tracked: None,
            });
            // A live hand refreshes the target; a lost one is held, then let go.
            let live = hand.filter(|h| h.lost_for == 0.0);
            if let Some(h) = live {
                let t = Self::tracked_target(inp, h, &sp);
                if st.weight <= 0.0 {
                    // Coming back into view in the hand-only view: start where the hand is.
                    if hand_only {
                        st.wrist = t.wrist;
                        st.vel = Vec3::default();
                        st.palm = t.palm;
                    }
                }
                st.tracked = Some(t);
            }
            let held = hand.is_some_and(|h| h.lost_for <= HOLD);
            let want = if held && st.tracked.is_some() { 1.0 } else { 0.0 };
            st.weight = if want >= st.weight { (st.weight + dt * 6.0).min(want) } else { (st.weight - dt * 1.8).max(want) };
            if st.weight <= 0.0 && !held {
                st.tracked = None;
            }
            let k = smoothstep(0.0, 1.0, st.weight);
            let goal = match st.tracked {
                Some(t) if hand_only => t,
                Some(t) => TrackedTarget {
                    wrist: rest.wrist + (t.wrist - rest.wrist) * k,
                    palm: rest.palm.lerp(&t.palm, k, side),
                    thumb: rest.thumb.lerp(&t.thumb, k),
                    fingers: std::array::from_fn(|f| rest.fingers[f].lerp(&t.fingers[f], k)),
                    scale: 1.0,
                },
                None => rest,
            };
            // Wrist: a damped spring (no jitter, natural follow-through), in small enough steps
            // to stay stable at any frame rate; palm and fingers: exponential smoothing.
            let steps = (omega * dt / 0.25).ceil().clamp(1.0, 16.0);
            let h = dt / steps;
            for _ in 0..steps as usize {
                let acc = (goal.wrist - st.wrist) * (omega * omega) - st.vel * (2.0 * sp.zeta * omega);
                st.vel = st.vel + acc * h;
                st.wrist = st.wrist + st.vel * h;
            }
            let a = 1.0 - (-rate * dt).exp();
            st.palm = st.palm.lerp(&goal.palm, a, side);
            st.thumb = st.thumb.lerp(&goal.thumb, a);
            for f in 0..4 {
                st.fingers[f] = st.fingers[f].lerp(&goal.fingers[f], a);
            }
            st.scale += (goal.scale - st.scale) * a;
            // Elbows bend down, out and back; a raised hand swings the elbow below it.
            let sign = side.sign();
            let base_pole = Vec3::new(sign * 0.6, 0.7, -0.4);
            let pole = (base_pole + st.palm.distal * (-0.6 * k)).norm();
            self.sides[i] = Some(st);
            arms[i] = Some(ArmTarget {
                side,
                wrist: st.wrist,
                palm: st.palm,
                thumb: st.thumb,
                fingers: st.fingers,
                pole,
                scale: st.scale,
                weight: st.weight,
                hand_only,
            });
        }
        let arms = arms.map(|a| a.expect("both sides animated"));
        let input = BodyInput {
            yaw: inp.head_angles.0,
            pitch: inp.head_angles.1,
            roll: inp.head_angles.2,
            wrists: std::array::from_fn(|i| {
                let side = Side::BOTH[i];
                (arms[i].weight > 0.0 && !hand_only).then(|| arms[i].wrist - inp.rig.shoulder(side))
            }),
            raised: std::array::from_fn(|i| if hand_only { 0.0 } else { arms[i].weight }),
        };
        let body = self.body.estimate(&input, dt);
        AvatarHands { arms, body, rig: *inp.rig }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::hand_tracking::kinematics::HandPose;
    use crate::face::hand_tracking::landmarks::tests_support::synthetic_hand;

    fn tracked(side: Side, wrist: Vec2, size: f32, lost_for: f32) -> TrackedHand {
        let lm = synthetic_hand(wrist, size, 0.0);
        TrackedHand { side, landmarks: lm, pose: HandPose::from_landmarks(&lm, side), gesture: None, fingers_up: 5, score: 0.99, lost_for, velocity: Vec2::ZERO }
    }

    fn input<'a>(hands: &'a [Option<TrackedHand>; 2], rig: &'a ArmRig, s: &'a HandSettings, placement: AvatarPlacement, time: f32) -> AnimInput<'a> {
        AnimInput {
            hands,
            face: Some((Vec2::new(640.0, 300.0), 100.0)),
            frame: (1280, 720),
            placement,
            head: (Vec2::new(640.0, 300.0), 100.0),
            head_angles: (0.0, 0.0, 0.0),
            rig,
            settings: s,
            dt: 1.0 / 30.0,
            time,
            lag: 0.0,
        }
    }

    #[test]
    fn rigs_scale_with_the_avatar() {
        let human = ArmRig::for_avatar(&Avatar::default());
        let chibi = ArmRig::for_avatar(&Avatar { style: AvatarStyle::Chibi, ..Default::default() });
        assert!(chibi.reach() < human.reach() * 0.7);
        assert!(human.shoulder(Side::Right).x < 0.0 && human.shoulder(Side::Left).x > 0.0, "the right shoulder is on the image left");
        let bear = ArmRig::for_avatar(&Avatar { species: Species::Bear, ..Default::default() });
        assert_eq!(bear.kind, HandKind::Paw);
        assert_eq!(ArmRig::for_avatar(&Avatar { outfit: Outfit::Tee, ..Default::default() }).sleeve, Sleeve::Short);
    }

    #[test]
    fn a_raised_hand_lifts_the_arm_and_rests_again_when_lost() {
        let rig = ArmRig::for_avatar(&Avatar::default());
        let s = HandSettings::default();
        let mut anim = HandAnimator::new();
        let none = [None, None];
        let rest_y = anim.update(&input(&none, &rig, &s, AvatarPlacement::Character, 0.0)).arms[Side::Right.index()].wrist.y;
        // The user's right hand raised beside the face (image left of it), palm length about
        // a real palm at the head's distance.
        let mut hands = [None, Some(tracked(Side::Right, Vec2::new(470.0, 380.0), 82.0, 0.0))];
        let mut out = None;
        for i in 0..30 {
            out = Some(anim.update(&input(&hands, &rig, &s, AvatarPlacement::Character, i as f32 / 30.0)));
        }
        let out = out.unwrap();
        let r = out.arms[Side::Right.index()];
        assert!(r.weight > 0.99, "{r:?}");
        assert!(r.wrist.y < rest_y - 2.0, "raised: {} vs rest {rest_y}", r.wrist.y);
        assert!(r.wrist.x < 0.0, "on the right (image left) side: {:?}", r.wrist);
        assert!(r.wrist.z.abs() < 0.6, "about at the head's depth: {:?}", r.wrist);
        assert!(out.body.shoulder_offset[Side::Right.index()].y < 0.0, "shoulder shrugs");
        let l = out.arms[Side::Left.index()];
        assert_eq!(l.weight, 0.0, "the other arm rests");
        // The posed arm keeps its bone lengths and reaches the target.
        let sk = pose_arm(&rig, rig.shoulder(Side::Right), &r, None);
        assert!(((sk.elbow - sk.shoulder).len() - rig.upper).abs() < 1e-3);
        assert!((sk.wrist - r.wrist).len() < 0.05, "{:?} vs {:?}", sk.wrist, r.wrist);
        assert!(sk.fingers[1][3].y < sk.wrist.y, "fingers up");
        // Lost: held for a moment, then back to rest.
        hands[1].as_mut().unwrap().lost_for = 0.1;
        let held = anim.update(&input(&hands, &rig, &s, AvatarPlacement::Character, 1.0));
        assert!(held.arms[1].weight > 0.95);
        hands[1].as_mut().unwrap().lost_for = 1.0;
        let mut last = held;
        for i in 0..60 {
            last = anim.update(&input(&hands, &rig, &s, AvatarPlacement::Character, 1.0 + i as f32 / 30.0));
        }
        assert_eq!(last.arms[1].weight, 0.0);
        assert!((last.arms[1].wrist.y - rest_y).abs() < 0.2, "back at rest: {} vs {rest_y}", last.arms[1].wrist.y);
    }

    #[test]
    fn disabled_side_stays_at_rest() {
        let rig = ArmRig::for_avatar(&Avatar::default());
        let s = HandSettings { right: false, ..Default::default() };
        let mut anim = HandAnimator::new();
        let hands = [None, Some(tracked(Side::Right, Vec2::new(470.0, 380.0), 82.0, 0.0))];
        for i in 0..10 {
            let out = anim.update(&input(&hands, &rig, &s, AvatarPlacement::Character, i as f32 / 30.0));
            assert_eq!(out.arms[1].weight, 0.0);
        }
    }

    #[test]
    fn face_placement_puts_the_hand_over_the_real_one() {
        let rig = ArmRig::for_avatar(&Avatar::default());
        let s = HandSettings::default();
        let mut anim = HandAnimator::new();
        let hands = [Some(tracked(Side::Left, Vec2::new(900.0, 500.0), 120.0, 0.0)), None];
        let out = anim.update(&input(&hands, &rig, &s, AvatarPlacement::Face, 0.0));
        let a = out.arms[0];
        assert!(a.hand_only);
        // Projected back to pixels, the wrist lands on the tracked wrist.
        let k = VIEW_DISTANCE / (VIEW_DISTANCE - a.wrist.z);
        let px = Vec2::new(640.0, 300.0) + Vec2::new(a.wrist.x, a.wrist.y) * (k * 100.0);
        assert!(px.dist(Vec2::new(900.0, 500.0)) < 2.0, "{px:?}");
        // And the drawn palm is as long as the real one.
        let sk = pose_arm(&rig, rig.shoulder(Side::Left), &a, None);
        let palm = (sk.fingers[1][0] - sk.wrist).len() * k * 100.0;
        assert!((palm - 120.0).abs() < 6.0, "palm {palm}");
    }

    #[test]
    fn gestures_shape_the_fingers() {
        let rig = ArmRig::for_avatar(&Avatar::default());
        let s = HandSettings { style: HandStyle::Expressive, ..Default::default() };
        let mut anim = HandAnimator::new();
        let mut h = tracked(Side::Right, Vec2::new(470.0, 380.0), 82.0, 0.0);
        h.gesture = Some(GestureReading { gesture: Gesture::Fist, confidence: 1.0, held: 0.5 });
        let hands = [None, Some(h)];
        let mut out = None;
        for i in 0..30 {
            out = Some(anim.update(&input(&hands, &rig, &s, AvatarPlacement::Character, i as f32 / 30.0)));
        }
        let f = out.unwrap().arms[1].fingers;
        assert!(f.iter().all(|f| f.flex[1] > 0.8), "tracked flat hand pulled toward a fist: {f:?}");
        // With gestures off, the tracked (flat) fingers stay.
        let off = HandSettings { gestures: false, ..s };
        let mut anim = HandAnimator::new();
        let mut out = None;
        for i in 0..30 {
            out = Some(anim.update(&input(&hands, &rig, &off, AvatarPlacement::Character, i as f32 / 30.0)));
        }
        assert!(out.unwrap().arms[1].fingers.iter().all(|f| f.flex[1] < 0.2));
    }
}
