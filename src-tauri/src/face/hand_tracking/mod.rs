//! Real-time hand tracking that animates the avatar's own arms, hands and fingers.
//!
//! ```text
//! camera frame ─► hand_detection (MediaPipe palm detector; re-run only to (re)acquire hands)
//!              ─► landmarks      (21 3D points + handedness per hand; the crop follows the hand)
//!              ─► HandTracker    (left/right slots, One Euro smoothing, short-loss handling)
//!              ─► kinematics     (palm frame, wrist rotation, finger joint angles; two-bone IK)
//!              ─► gesture        (open palm, fist, thumbs up/down, pointing, peace, OK, pinch,
//!                                 wave, rock-on, call-me; finger counting)
//!              ─► hand_animation (retarget onto the avatar's arm rig: springs, gestures, idle)
//!                 body_tracking  (upper body estimated from head + hands; pose engine slot)
//! ```
//!
//! Hand inference runs on its own thread ([`HandWorker`]): the face pipeline hands it each
//! camera frame, tracks the face meanwhile, and takes the newest hand result (waiting a few
//! milliseconds when the hands are about to finish, predicting the wrist forward otherwise).
//! A slow or failing hand tracker therefore never holds up the avatar or the recording; the
//! arms just rest.
//!
//! ## Engine choices (evaluated)
//!
//! * **MediaPipe Hand Landmarker** — used. Its palm detector + 21-point landmark model
//!   (Apache-2.0) is the de-facto standard, gives 3D points and handedness, and ships as ONNX
//!   (Qualcomm AI Hub export) beside the face models.
//! * **ONNX Runtime** — not used yet. It would run these same models 2–3× faster and can use
//!   CoreML / DirectML / CUDA, but adds a large native library per platform that must be
//!   bundled and signed with the app. Inference here goes through tract (pure Rust, already
//!   used for the face); [`HandEngine`] is the seam for an ORT-backed engine.
//! * **GPU landmark processing** — not worthwhile: after inference there are 42 points per
//!   frame, microseconds of work. GPU only matters for inference itself (ORT execution
//!   providers, or Apple Vision's hand pose request on macOS — another possible engine).
//! * **wgpu / Three.js rendering** — not used. The avatar is drawn in Rust (tiny-skia vector
//!   rendering of a 3D-projected rig) on the camera-effects thread, straight into the frames
//!   the recorder composes. Rendering in the webview with Three.js would need every frame
//!   read back and sent to Rust; wgpu would need a mesh avatar pipeline and a GPU readback.
//!   The arms add about a millisecond on the CPU.

pub mod body_tracking;
pub mod gesture;
pub mod hand_animation;
pub mod hand_detection;
pub mod kinematics;
pub mod landmarks;

use super::tracking::OneEuro;
use super::{Vec2, Vec3};
use crate::frame::Frame;
use gesture::{FingerStates, Gesture, GestureReading, GestureRecognizer};
use kinematics::HandPose;
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const HAND_POINTS: usize = 21;

// ------------------------------------------------------------------ settings

/// How the avatar's hands move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HandStyle {
    /// Follows your hands faithfully.
    #[default]
    Natural,
    /// Bigger, bouncier moves; gestures come out crisp.
    Expressive,
    /// Gentle, slower moves.
    Calm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HandSettings {
    pub enabled: bool,
    /// Track the left / right hand.
    pub left: bool,
    pub right: bool,
    /// Recognize gestures (and let them shape the avatar's fingers).
    pub gestures: bool,
    /// 0 = only clearly visible hands … 1 = also faint or partly hidden ones.
    pub sensitivity: f32,
    /// 0 = most responsive … 1 = steadiest.
    pub smoothing: f32,
    /// Movement size (0.5..1.5; 1 = as you move).
    pub intensity: f32,
    pub style: HandStyle,
}

impl Default for HandSettings {
    fn default() -> Self {
        Self { enabled: true, left: true, right: true, gestures: true, sensitivity: 0.5, smoothing: 0.5, intensity: 1.0, style: HandStyle::Natural }
    }
}

impl HandSettings {
    pub fn sanitized(mut self) -> Self {
        let unit = |v: f32, d: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { d };
        self.sensitivity = unit(self.sensitivity, 0.5);
        self.smoothing = unit(self.smoothing, 0.5);
        self.intensity = if self.intensity.is_finite() { self.intensity.clamp(0.5, 1.5) } else { 1.0 };
        self
    }

    pub fn wants(&self, side: Side) -> bool {
        self.enabled
            && match side {
                Side::Left => self.left,
                Side::Right => self.right,
            }
    }

    /// Hands to look for.
    pub fn max_hands(&self) -> usize {
        Side::BOTH.iter().filter(|s| self.wants(**s)).count()
    }
}

// ------------------------------------------------------------------ hands

/// The subject's own left or right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];

    pub fn index(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
        }
    }

    /// Which way the side lies on an unmirrored picture of a person facing the camera: the
    /// right hand is on the image left (-1), the left on the image right (+1).
    pub fn sign(self) -> f32 {
        match self {
            Side::Left => 1.0,
            Side::Right => -1.0,
        }
    }

    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// One hand from an engine, in frame pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct HandObservation {
    pub score: f32,
    /// Probability that this is the subject's right hand.
    pub right: f32,
    pub landmarks: [Vec3; HAND_POINTS],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectOptions {
    pub max_hands: usize,
    pub sensitivity: f32,
}

/// A hand landmark engine.
pub trait HandEngine: Send {
    fn name(&self) -> &'static str;
    fn detect(&mut self, frame: &Frame, opts: &DetectOptions) -> Vec<HandObservation>;
    /// Forget tracked hands (camera switched).
    fn reset(&mut self);
}

/// A hand followed over time.
#[derive(Debug, Clone)]
pub struct TrackedHand {
    pub side: Side,
    /// Smoothed landmarks (frame pixels; z relative to the wrist, away from the camera).
    pub landmarks: [Vec3; HAND_POINTS],
    pub pose: HandPose,
    pub gesture: Option<GestureReading>,
    /// Extended fingers, thumb included.
    pub fingers_up: u8,
    pub score: f32,
    /// Seconds since the hand was last seen (0 = this frame).
    pub lost_for: f32,
    /// Wrist velocity (pixels per second).
    pub velocity: Vec2,
}

struct Slot {
    filters: Vec<[OneEuro; 3]>,
    gestures: GestureRecognizer,
    last: TrackedHand,
    /// Running handedness evidence (probability of a right hand).
    right_avg: f32,
}

/// Seconds a lost hand is remembered.
const FORGET: f32 = 1.5;
/// Palm points get steadier smoothing than the fingers.
const PALM_POINTS: [usize; 6] = [0, 1, 5, 9, 13, 17];

pub struct HandTracker {
    engine: Box<dyn HandEngine>,
    slots: [Option<Slot>; 2],
    last_time: Option<Instant>,
    /// Milliseconds the engine took on the latest frame.
    pub engine_ms: f32,
}

impl HandTracker {
    pub fn with_engine(engine: Box<dyn HandEngine>) -> Self {
        Self { engine, slots: [None, None], last_time: None, engine_ms: 0.0 }
    }

    pub fn reset(&mut self) {
        self.engine.reset();
        self.slots = [None, None];
        self.last_time = None;
    }

    /// Match this frame's hands to the left / right slots: a live slot keeps the hand nearest
    /// its last wrist; new hands go by handedness (or to the free side).
    fn assign(&self, mut obs: Vec<HandObservation>) -> [Option<HandObservation>; 2] {
        let mut out: [Option<HandObservation>; 2] = [None, None];
        for side in Side::BOTH {
            let Some(slot) = self.slots[side.index()].as_ref().filter(|s| s.last.lost_for < 0.3) else { continue };
            let w = slot.last.landmarks[0].xy();
            let near = obs
                .iter()
                .enumerate()
                .map(|(j, o)| (j, o.landmarks[0].xy().dist(w) / landmarks::palm_length(&o.landmarks).max(10.0)))
                .filter(|(_, d)| *d < 1.2)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((j, _)) = near {
                out[side.index()] = Some(obs.remove(j));
            }
        }
        obs.sort_by(|a, b| (b.right - 0.5).abs().total_cmp(&(a.right - 0.5).abs()));
        for o in obs {
            let want = if o.right >= 0.5 { Side::Right } else { Side::Left };
            let side = if out[want.index()].is_none() {
                want
            } else if out[want.other().index()].is_none() {
                want.other()
            } else {
                continue;
            };
            out[side.index()] = Some(o);
        }
        out
    }

    fn tune(filters: &mut [[OneEuro; 3]], smoothing: f32) {
        let s = smoothing.clamp(0.0, 1.0);
        let cut = 4.0 + (1.0 - 4.0) * s;
        for (i, f) in filters.iter_mut().enumerate() {
            let k = if PALM_POINTS.contains(&i) { 0.8 } else { 1.0 };
            for (axis, e) in f.iter_mut().enumerate() {
                // Depth is the noisiest axis.
                let (c, b) = if axis == 2 { (cut * 0.6, 0.02) } else { (cut, 0.035) };
                e.min_cutoff = c * k;
                e.beta = b;
            }
        }
    }

    /// Track one frame. Returns the left and right hands (`lost_for > 0` while missing).
    pub fn update(&mut self, frame: &Frame, s: &HandSettings) -> [Option<TrackedHand>; 2] {
        let now = frame.captured_at;
        let dt = self.last_time.map(|t| now.saturating_duration_since(t).as_secs_f32()).unwrap_or(1.0 / 30.0).clamp(1.0 / 240.0, 0.25);
        self.last_time = Some(now);
        let t0 = Instant::now();
        let obs = self.engine.detect(frame, &DetectOptions { max_hands: s.max_hands().max(1), sensitivity: s.sensitivity });
        self.engine_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let mut assigned = self.assign(obs);

        // Handedness evidence can move a hand that was first put on the wrong side.
        for side in Side::BOTH {
            let i = side.index();
            let (Some(o), Some(slot)) = (assigned[i].as_ref(), self.slots[i].as_mut()) else { continue };
            slot.right_avg += (o.right - slot.right_avg) * 0.15;
            let wrong = match side {
                Side::Right => slot.right_avg < 0.2,
                Side::Left => slot.right_avg > 0.8,
            };
            let j = side.other().index();
            if wrong && assigned[j].is_none() {
                assigned.swap(i, j);
                self.slots.swap(i, j);
                if let Some(moved) = self.slots[j].as_mut() {
                    moved.last.side = side.other();
                    moved.gestures.reset();
                }
            }
        }

        let mut out: [Option<TrackedHand>; 2] = [None, None];
        for side in Side::BOTH {
            let i = side.index();
            if !s.wants(side) {
                self.slots[i] = None;
                continue;
            }
            match assigned[i].take() {
                Some(o) => {
                    let slot = self.slots[i].get_or_insert_with(|| Slot {
                        filters: Vec::new(),
                        gestures: GestureRecognizer::new(),
                        last: TrackedHand { side, landmarks: o.landmarks, pose: HandPose::relaxed(side), gesture: None, fingers_up: 0, score: 0.0, lost_for: 0.0, velocity: Vec2::ZERO },
                        right_avg: o.right,
                    });
                    // Re-seed after a dropout so the hand does not glide in from where it was.
                    if slot.filters.len() != HAND_POINTS || slot.last.lost_for > 0.3 {
                        slot.filters = (0..HAND_POINTS).map(|_| std::array::from_fn(|_| OneEuro::new(2.0, 0.03))).collect();
                        slot.gestures.reset();
                        slot.last.velocity = Vec2::ZERO;
                        slot.last.landmarks = o.landmarks;
                    }
                    Self::tune(&mut slot.filters, s.smoothing);
                    let prev = slot.last.landmarks[0].xy();
                    let pts: [Vec3; HAND_POINTS] = std::array::from_fn(|k| {
                        let f = &mut slot.filters[k];
                        let p = o.landmarks[k];
                        Vec3::new(f[0].filter(p.x, dt), f[1].filter(p.y, dt), f[2].filter(p.z, dt))
                    });
                    let v = (pts[0].xy() - prev) * (1.0 / dt);
                    let velocity = slot.last.velocity.lerp(v, 0.5);
                    let pose = HandPose::from_landmarks(&pts, side);
                    let states = FingerStates::measure(&pose, &pts);
                    let gesture = if s.gestures {
                        slot.gestures.update(&states, &pts, dt)
                    } else {
                        slot.gestures.reset();
                        None
                    };
                    slot.last = TrackedHand { side, landmarks: pts, pose, gesture, fingers_up: states.count(), score: o.score, lost_for: 0.0, velocity };
                    out[i] = Some(slot.last.clone());
                }
                None => {
                    let forget = match self.slots[i].as_mut() {
                        Some(slot) => {
                            slot.last.lost_for += dt;
                            slot.last.gesture = None;
                            slot.last.lost_for > FORGET
                        }
                        None => false,
                    };
                    if forget {
                        self.slots[i] = None;
                    }
                    out[i] = self.slots[i].as_ref().map(|s| s.last.clone());
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------------ worker thread

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HandsState {
    /// Hand tracking is off (or the face mode has no avatar).
    #[default]
    Off,
    Loading,
    Unavailable,
    /// Running, no hand in view.
    Searching,
    Tracking,
}

/// The newest hand-tracking result.
#[derive(Debug, Clone, Default)]
pub struct HandsFrame {
    /// Left, right.
    pub hands: [Option<TrackedHand>; 2],
    /// The pipeline frame number it was computed from (0 = none yet).
    pub seq: u64,
    pub captured_at: Option<Instant>,
}

struct Job {
    frame: Frame,
    seq: u64,
    settings: HandSettings,
}

#[derive(Default)]
struct WorkerStatus {
    state: HandsState,
    engine: Option<&'static str>,
    error: Option<String>,
    ms: f32,
    fps: f32,
}

struct Inner {
    job: Mutex<Option<Job>>,
    job_cv: Condvar,
    result: Mutex<HandsFrame>,
    result_cv: Condvar,
    spare: Mutex<Option<Vec<u8>>>,
    reset: AtomicBool,
    quit: AtomicBool,
    status: Mutex<WorkerStatus>,
}

/// Creates the engine on the worker thread.
pub type EngineFactory = Box<dyn FnOnce() -> Result<Box<dyn HandEngine>, String> + Send>;

/// Runs hand tracking on its own thread, always on the newest frame handed to it.
pub struct HandWorker {
    inner: Arc<Inner>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub started: Instant,
}

impl HandWorker {
    /// Start a worker; `factory` creates the engine on the worker thread (the MediaPipe
    /// engine is [`hand_detection::create_engine`]).
    pub fn with_factory(factory: EngineFactory) -> Self {
        let inner = Arc::new(Inner {
            job: Mutex::new(None),
            job_cv: Condvar::new(),
            result: Mutex::new(HandsFrame::default()),
            result_cv: Condvar::new(),
            spare: Mutex::new(None),
            reset: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            status: Mutex::new(WorkerStatus { state: HandsState::Loading, ..Default::default() }),
        });
        let i = inner.clone();
        let thread = std::thread::Builder::new()
            .name("hand-tracking".into())
            .spawn(move || run(i, factory))
            .map_err(|e| {
                let mut st = inner.status.lock();
                st.state = HandsState::Unavailable;
                st.error = Some(format!("hand tracking thread: {e}"));
            })
            .ok();
        Self { inner, thread, started: Instant::now() }
    }

    /// Hand a frame over (copied into a recycled buffer); replaces one not yet started.
    pub fn submit(&self, frame: &Frame, seq: u64, settings: &HandSettings) {
        let mut job = self.inner.job.lock();
        let mut data = match job.take() {
            Some(old) => old.frame.data,
            None => self.inner.spare.lock().take().unwrap_or_default(),
        };
        data.clear();
        data.extend_from_slice(&frame.data);
        let mut f = Frame::new(frame.width, frame.height, data);
        f.captured_at = frame.captured_at;
        *job = Some(Job { frame: f, seq, settings: settings.clone() });
        self.inner.job_cv.notify_one();
    }

    /// Forget tracked hands before the next frame.
    pub fn reset(&self) {
        self.inner.reset.store(true, Ordering::Relaxed);
        *self.inner.result.lock() = HandsFrame::default();
    }

    /// The newest result, waiting until `deadline` for the one from frame `seq` (not at all
    /// while the engine is still loading or failed).
    pub fn wait(&self, seq: u64, deadline: Instant) -> HandsFrame {
        let mut r = self.inner.result.lock();
        while r.seq < seq && matches!(self.state(), HandsState::Searching | HandsState::Tracking) {
            if self.inner.result_cv.wait_until(&mut r, deadline).timed_out() {
                break;
            }
        }
        r.clone()
    }

    pub fn state(&self) -> HandsState {
        self.inner.status.lock().state
    }

    /// State, engine name, error, milliseconds per frame, frames per second.
    pub fn status(&self) -> (HandsState, Option<&'static str>, Option<String>, f32, f32) {
        let s = self.inner.status.lock();
        (s.state, s.engine, s.error.clone(), s.ms, s.fps)
    }
}

impl Drop for HandWorker {
    fn drop(&mut self) {
        self.inner.quit.store(true, Ordering::Relaxed);
        {
            let _g = self.inner.job.lock();
            self.inner.job_cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn next_job(inner: &Inner) -> Option<Job> {
    let mut job = inner.job.lock();
    loop {
        if inner.quit.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(j) = job.take() {
            return Some(j);
        }
        inner.job_cv.wait_for(&mut job, Duration::from_millis(250));
    }
}

fn run(inner: Arc<Inner>, factory: EngineFactory) {
    crate::platform::set_thread_role(crate::platform::ThreadRole::Capture);
    let t0 = Instant::now();
    let mut tracker = match factory() {
        Ok(e) => {
            log::info!("hands: {} ready in {} ms", e.name(), t0.elapsed().as_millis());
            let mut st = inner.status.lock();
            st.state = HandsState::Searching;
            st.engine = Some(e.name());
            HandTracker::with_engine(e)
        }
        Err(e) => {
            log::warn!("hands: tracking unavailable: {e}");
            {
                let mut st = inner.status.lock();
                st.state = HandsState::Unavailable;
                st.error = Some(e);
            }
            // Under the result lock, so a waiter between its check and its wait still wakes.
            {
                let _r = inner.result.lock();
                inner.result_cv.notify_all();
            }
            // Keep draining jobs so their buffers are freed, until asked to quit.
            while next_job(&inner).is_some() {}
            return;
        }
    };
    let (mut frames, mut window) = (0u32, Instant::now());
    while let Some(job) = next_job(&inner) {
        if inner.reset.swap(false, Ordering::Relaxed) {
            tracker.reset();
        }
        let start = Instant::now();
        let hands = tracker.update(&job.frame, &job.settings);
        let took = start.elapsed().as_secs_f32() * 1000.0;
        let live = hands.iter().flatten().any(|h| h.lost_for == 0.0);
        {
            let mut r = inner.result.lock();
            *r = HandsFrame { hands, seq: job.seq, captured_at: Some(job.frame.captured_at) };
        }
        inner.result_cv.notify_all();
        *inner.spare.lock() = Some(job.frame.data);
        frames += 1;
        let mut st = inner.status.lock();
        st.state = if live { HandsState::Tracking } else { HandsState::Searching };
        st.ms = if st.ms > 0.0 { st.ms * 0.85 + took * 0.15 } else { took };
        let win = window.elapsed().as_secs_f32();
        if win >= 1.0 {
            st.fps = frames as f32 / win;
            frames = 0;
            window = Instant::now();
        }
    }
}

// ------------------------------------------------------------------ status

/// One hand, for the UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandReadout {
    pub side: Side,
    pub gesture: Option<Gesture>,
    pub confidence: f32,
    pub fingers: u8,
    pub score: f32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandsStatus {
    pub state: HandsState,
    pub engine: Option<String>,
    pub error: Option<String>,
    pub fps: f32,
    pub track_ms: f32,
    pub left: Option<HandReadout>,
    pub right: Option<HandReadout>,
}

impl HandsStatus {
    pub fn from_worker(w: &HandWorker, frame: &HandsFrame) -> HandsStatus {
        let (state, engine, error, ms, fps) = w.status();
        let readout = |h: &Option<TrackedHand>| {
            h.as_ref().filter(|h| h.lost_for == 0.0).map(|h| HandReadout {
                side: h.side,
                gesture: h.gesture.map(|g| g.gesture),
                confidence: h.gesture.map_or(0.0, |g| g.confidence),
                fingers: h.fingers_up,
                score: h.score,
            })
        };
        HandsStatus { state, engine: engine.map(str::to_string), error, fps, track_ms: ms, left: readout(&frame.hands[0]), right: readout(&frame.hands[1]) }
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// An engine that plays back scripted hands (shared so a test can change them).
    pub struct Scripted(pub Arc<Mutex<Vec<HandObservation>>>);

    impl HandEngine for Scripted {
        fn name(&self) -> &'static str {
            "scripted hands"
        }
        fn detect(&mut self, _f: &Frame, opts: &DetectOptions) -> Vec<HandObservation> {
            self.0.lock().iter().take(opts.max_hands).cloned().collect()
        }
        fn reset(&mut self) {}
    }

    pub fn observation(wrist: Vec2, size: f32, right: f32) -> HandObservation {
        HandObservation { score: 0.95, right, landmarks: landmarks::tests_support::synthetic_hand(wrist, size, 0.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::{observation, Scripted};
    use super::*;

    fn frame_at(t: Instant) -> Frame {
        let mut f = Frame::new(64, 48, vec![0; 64 * 48 * 4]);
        f.captured_at = t;
        f
    }

    #[test]
    fn settings_sanitize_and_roundtrip() {
        let s = HandSettings { sensitivity: f32::NAN, intensity: 9.0, smoothing: -1.0, ..Default::default() }.sanitized();
        assert_eq!((s.sensitivity, s.intensity, s.smoothing), (0.5, 1.5, 0.0));
        let j = serde_json::to_string(&HandSettings::default()).unwrap();
        assert!(j.contains("\"style\":\"natural\"") && j.contains("\"gestures\":true"), "{j}");
        let partial: HandSettings = serde_json::from_str(r#"{"right":false}"#).unwrap();
        assert!(partial.enabled && partial.left && !partial.right);
        assert_eq!(partial.max_hands(), 1);
        assert_eq!(HandSettings { enabled: false, ..Default::default() }.max_hands(), 0);
    }

    #[test]
    fn hands_go_to_their_sides_and_stay_there() {
        let script = Arc::new(Mutex::new(vec![observation(Vec2::new(200.0, 300.0), 80.0, 0.9), observation(Vec2::new(500.0, 300.0), 80.0, 0.1)]));
        let mut t = HandTracker::with_engine(Box::new(Scripted(script.clone())));
        let s = HandSettings::default();
        let t0 = Instant::now();
        let out = t.update(&frame_at(t0), &s);
        let right = out[Side::Right.index()].as_ref().expect("right");
        assert!(right.landmarks[0].x < 250.0, "the right hand is the one the model calls right");
        assert!(out[Side::Left.index()].as_ref().unwrap().landmarks[0].x > 450.0);
        // A frame where the model is unsure (0.5) about both: continuity keeps the sides.
        for o in script.lock().iter_mut() {
            o.right = 0.5;
        }
        let out = t.update(&frame_at(t0 + Duration::from_millis(33)), &s);
        assert!(out[Side::Right.index()].as_ref().unwrap().landmarks[0].x < 250.0);
        // Only the right side wanted: the left is dropped.
        let only_right = HandSettings { left: false, ..Default::default() };
        let out = t.update(&frame_at(t0 + Duration::from_millis(66)), &only_right);
        assert!(out[Side::Left.index()].is_none() && out[Side::Right.index()].is_some());
    }

    #[test]
    fn a_lost_hand_is_held_then_forgotten() {
        let script = Arc::new(Mutex::new(vec![observation(Vec2::new(200.0, 300.0), 80.0, 0.9)]));
        let mut t = HandTracker::with_engine(Box::new(Scripted(script.clone())));
        let s = HandSettings::default();
        let t0 = Instant::now();
        for i in 0..5 {
            t.update(&frame_at(t0 + Duration::from_millis(33 * i)), &s);
        }
        script.lock().clear();
        let held = t.update(&frame_at(t0 + Duration::from_millis(200)), &s);
        let h = held[1].as_ref().expect("held");
        assert!(h.lost_for > 0.0 && h.gesture.is_none());
        let mut last = held;
        for i in 0..12 {
            last = t.update(&frame_at(t0 + Duration::from_millis(400 + 200 * i)), &s);
        }
        assert!(last[1].is_none(), "forgotten after a while");
    }

    #[test]
    fn worker_tracks_off_thread_and_reports() {
        let script = Arc::new(Mutex::new(vec![observation(Vec2::new(30.0, 30.0), 12.0, 0.9)]));
        let s2 = script.clone();
        let w = HandWorker::with_factory(Box::new(move || Ok(Box::new(Scripted(s2)) as Box<dyn HandEngine>)));
        let f = frame_at(Instant::now());
        // While loading, waiting returns at once.
        let deadline = Instant::now() + Duration::from_secs(2);
        while w.state() == HandsState::Loading && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut got = HandsFrame::default();
        for seq in 1..=5 {
            w.submit(&f, seq, &HandSettings::default());
            got = w.wait(seq, Instant::now() + Duration::from_secs(2));
        }
        assert_eq!(got.seq, 5);
        assert!(got.hands[1].is_some(), "right hand tracked");
        assert_eq!(w.state(), HandsState::Tracking);
        let st = HandsStatus::from_worker(&w, &got);
        assert_eq!(st.engine.as_deref(), Some("scripted hands"));
        assert!(st.right.is_some() && st.left.is_none());
        // Reset clears the result right away.
        w.reset();
        assert_eq!(w.wait(0, Instant::now()).seq, 0);
    }

    #[test]
    fn a_failing_engine_reports_unavailable_without_blocking() {
        let w = HandWorker::with_factory(Box::new(|| Err("no models".to_string())));
        let t = Instant::now();
        w.submit(&frame_at(t), 1, &HandSettings::default());
        let r = w.wait(1, Instant::now() + Duration::from_secs(2));
        assert_eq!(r.seq, 0);
        assert!(t.elapsed() < Duration::from_millis(1900), "returns once the failure is known");
        let deadline = Instant::now() + Duration::from_secs(2);
        while w.state() != HandsState::Unavailable && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(w.state(), HandsState::Unavailable);
        assert_eq!(w.status().2.as_deref(), Some("no models"));
    }
}
