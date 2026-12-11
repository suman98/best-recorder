//! The real-time face transformation pipeline: one camera frame in, one transformed frame
//! out, on the camera-effects thread.
//!
//! * Tracking runs on every frame the mode needs it for, so the avatar and the picture it is
//!   drawn over always come from the same camera frame.
//! * Switching mode, avatar or placement cross-fades over a quarter second, including
//!   during a recording.
//! * When the face is briefly lost the last pose is held while the expression relaxes; the
//!   avatar then drifts into an idle animation (breathing, blinking). If tracking is not
//!   available at all, or the face is gone in Face placement, the original camera is shown
//!   instead, unless the privacy shield is on, in which case the real camera never appears
//!   while an avatar mode is selected.
//! * The tracker loads its models on a background thread; nothing here blocks for long.
//! * With an avatar on, hand tracking runs on its own thread at the same time as face
//!   tracking; its newest result drives the avatar's arms, hands and fingers (see
//!   [`super::hand_tracking`]). If it is slow or fails, the avatar keeps going with resting arms.

use super::avatar::{self, Avatar, AvatarPose, AvatarRenderer, RenderOptions};
use super::effects::{overlay_on_frame, EffectParams, EffectsProcessor};
use super::expression::Expression;
use super::hand_tracking::hand_animation::{AnimInput, ArmRig, HandAnimator};
use super::hand_tracking::{hand_detection, EngineFactory, HandWorker, HandsFrame, HandsState, HandsStatus};
use super::tracking::{FaceTracker, TrackedFace};
use super::{smoothstep, AvatarPlacement, FaceMode, FaceSettings, TrackingEngine, Vec2};
use crate::frame::Frame;
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a lost face is held (pose frozen, expression relaxing) before idling.
const HOLD: f32 = 0.6;
/// Idle blend time after the hold.
const TO_IDLE: f32 = 0.8;
/// Cross-fade length for mode / avatar / fallback switches.
const FADE: f32 = 0.28;
/// After face tracking, how much longer to wait for this frame's hands, and the latest that
/// wait may end after the frame started. Past either the newest earlier result is used
/// (extrapolated), so slow hand tracking never holds the camera back.
const HAND_GRACE: Duration = Duration::from_millis(8);
const HAND_BUDGET: Duration = Duration::from_millis(30);
/// A failed hand tracker is retried after this long.
const HAND_RETRY: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackState {
    /// No tracking needed.
    #[default]
    Off,
    /// The tracker is loading its models.
    Loading,
    /// No tracker could be created (see `error`).
    Unavailable,
    /// Tracking, but no face has been found yet.
    Searching,
    Tracking,
    /// The face was lost moments ago; holding the last pose.
    Holding,
    /// The face has been gone for a while.
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Showing {
    /// The camera as is (face features off).
    #[default]
    Camera,
    /// The camera with face effects / cartoon look.
    Effects,
    /// A tracked avatar.
    Avatar,
    /// The avatar's idle animation (no face tracked).
    Idle,
    /// The original camera, because the avatar could not be tracked.
    Fallback,
}

/// Live status for the UI's tracking display.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceStatus {
    pub active: bool,
    pub mode: FaceMode,
    pub engine: Option<String>,
    pub tracking: TrackState,
    pub showing: Showing,
    /// Processed frames per second.
    pub fps: f32,
    pub track_ms: f32,
    pub render_ms: f32,
    pub error: Option<String>,
    /// Landmark confidence of the current face (0..1).
    pub confidence: f32,
    pub expression: Option<Expression>,
    /// Head angles in degrees.
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub calibrated: bool,
    pub hands: HandsStatus,
}

/// State shared between the UI commands and the pipeline thread.
pub struct FaceShared {
    settings: RwLock<FaceSettings>,
    shield_since: Mutex<Instant>,
    status: Mutex<FaceStatus>,
    calibrate: AtomicBool,
}

impl FaceShared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { settings: RwLock::new(FaceSettings::default()), shield_since: Mutex::new(Instant::now()), status: Mutex::new(FaceStatus::default()), calibrate: AtomicBool::new(false) })
    }
    pub fn settings(&self) -> FaceSettings {
        self.settings.read().clone()
    }
    pub fn set_settings(&self, s: FaceSettings) {
        let s = s.sanitized();
        let mut cur = self.settings.write();
        if *cur != s {
            if s.shielded() && !cur.shielded() {
                *self.shield_since.lock() = Instant::now();
            }
            *cur = s;
        }
    }
    /// When the privacy shield last came on. Camera frames captured before then may have been
    /// processed without it, so they must not be shown while it is on.
    pub fn shield_since(&self) -> Instant {
        *self.shield_since.lock()
    }
    pub fn request_calibration(&self) {
        self.calibrate.store(true, Ordering::Relaxed);
    }
    fn take_calibration(&self) -> bool {
        self.calibrate.swap(false, Ordering::Relaxed)
    }
    pub fn status(&self) -> FaceStatus {
        self.status.lock().clone()
    }
}

/// The result of processing one frame.
pub enum FaceOutput {
    /// Nothing to change: use the camera frame as is.
    Passthrough,
    Processed {
        frame: Arc<Frame>,
        /// The avatar's per-pixel coverage (0..255), usable as the foreground mask for
        /// camera background effects.
        coverage: Option<Vec<u8>>,
        /// The coverage is the complete foreground (a whole character on its backdrop), so no
        /// person segmentation is needed.
        complete: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Raw,
    Camera(FaceMode),
    Avatar(String, AvatarPlacement),
}

enum TrackerSlot {
    None,
    Loading(TrackingEngine, Arc<Mutex<Option<Result<FaceTracker, String>>>>),
    Ready(FaceTracker),
    Failed(TrackingEngine, String, Instant),
}

pub struct FacePipeline {
    shared: Arc<FaceShared>,
    tracker: TrackerSlot,
    renderer: AvatarRenderer,
    effects: EffectsProcessor,
    avatar: Option<(String, u64, Avatar)>,
    shown: Shown,
    last_out: Option<Arc<Frame>>,
    fade: Option<(Arc<Frame>, Instant)>,
    t0: Instant,
    last_time: Option<Instant>,
    size_ref: f32,
    /// Last face (for the idle drift) and whether one was ever seen.
    last_face: Option<TrackedFace>,
    calibrated: bool,
    /// Hand tracking (started the first time an avatar wants hands).
    hands: Option<HandWorker>,
    hand_engine: fn() -> EngineFactory,
    animator: HandAnimator,
    frame_seq: u64,
    hands_on: bool,
    // stats
    frames: u32,
    window: Instant,
    fps: f32,
}

const MAX_YAW: f32 = 0.95;
const MAX_PITCH: f32 = 0.6;
const MAX_ROLL: f32 = 0.7;

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Blinks are symmetric unless one eye clearly differs (a wink), and with the head turned
/// the far eye is foreshortened and unreliable, so the near eye drives both.
fn link_eyes(mut e: Expression, yaw: f32) -> Expression {
    let turn = smoothstep(0.2, 0.4, yaw.abs());
    // yaw > 0 turns the nose toward image-right, bringing the image-left ("a") eye nearer.
    let near = if yaw > 0.0 { e.blink_a } else { e.blink_b };
    let (a, b) = (e.blink_a + (near - e.blink_a) * turn, e.blink_b + (near - e.blink_b) * turn);
    let shared = smoothstep(0.45, 0.25, (a - b).abs());
    let avg = (a + b) / 2.0;
    e.blink_a = a + (avg - a) * shared;
    e.blink_b = b + (avg - b) * shared;
    e
}

fn idle_blink(t: f32) -> f32 {
    // A blink every ~3.7 s, a double blink every third time.
    let p = t % 11.1;
    let bump = |c: f32| 1.0 - smoothstep(0.0, 0.08, (p - c).abs());
    bump(0.1).max(bump(3.8)).max(bump(7.5)).max(bump(7.75))
}

impl FacePipeline {
    pub fn new(shared: Arc<FaceShared>) -> Self {
        let now = Instant::now();
        Self {
            shared,
            tracker: TrackerSlot::None,
            renderer: AvatarRenderer::new(),
            effects: EffectsProcessor::new(),
            avatar: None,
            shown: Shown::Raw,
            last_out: None,
            fade: None,
            t0: now,
            last_time: None,
            size_ref: 0.0,
            last_face: None,
            calibrated: false,
            hands: None,
            hand_engine: || Box::new(hand_detection::create_engine),
            animator: HandAnimator::new(),
            frame_seq: 0,
            hands_on: false,
            frames: 0,
            window: now,
            fps: 0.0,
        }
    }

    #[cfg(test)]
    pub fn shared(&self) -> &Arc<FaceShared> {
        &self.shared
    }

    /// Use another hand-tracking engine (tests).
    #[cfg(test)]
    pub fn set_hand_engine(&mut self, f: fn() -> EngineFactory) {
        self.hand_engine = f;
        self.hands = None;
    }

    /// The camera went away or face processing was switched off: forget the face (the
    /// tracker and its loaded models are kept).
    pub fn reset(&mut self) {
        if let TrackerSlot::Ready(t) = &mut self.tracker {
            t.reset();
        }
        if let Some(w) = &self.hands {
            w.reset();
        }
        self.animator.reset();
        self.last_face = None;
        self.last_out = None;
        self.fade = None;
        self.shown = Shown::Raw;
        self.last_time = None;
        self.size_ref = 0.0;
        let mut st = self.shared.status.lock();
        *st = FaceStatus { engine: st.engine.clone(), calibrated: st.calibrated, ..Default::default() };
    }

    fn ensure_tracker(&mut self, kind: TrackingEngine) {
        let want_new = match &self.tracker {
            TrackerSlot::None => true,
            TrackerSlot::Loading(k, _) => *k != kind,
            TrackerSlot::Ready(t) => t.kind != kind,
            TrackerSlot::Failed(k, _, at) => *k != kind || at.elapsed() > Duration::from_secs(15),
        };
        if want_new {
            let cell = Arc::new(Mutex::new(None));
            let c = cell.clone();
            let spawned = std::thread::Builder::new().name("face-load".into()).spawn(move || {
                let t0 = Instant::now();
                let r = FaceTracker::new(kind);
                match &r {
                    Ok(t) => log::info!("face: {} tracker ready in {} ms", t.engine_name(), t0.elapsed().as_millis()),
                    Err(e) => log::warn!("face: tracker unavailable: {e}"),
                }
                *c.lock() = Some(r);
            });
            self.tracker = match spawned {
                Ok(_) => TrackerSlot::Loading(kind, cell),
                Err(e) => TrackerSlot::Failed(kind, e.to_string(), Instant::now()),
            };
            return;
        }
        if let TrackerSlot::Loading(k, cell) = &self.tracker {
            let done = cell.lock().take();
            if let Some(r) = done {
                let k = *k;
                self.tracker = match r {
                    Ok(t) => TrackerSlot::Ready(t),
                    Err(e) => TrackerSlot::Failed(k, e, Instant::now()),
                };
            }
        }
    }

    /// Start (or restart, after a failure) hand tracking and hand it this frame. Returns the
    /// frame's number when the hands should be read back.
    fn submit_hands(&mut self, frame: &Frame, s: &FaceSettings) -> Option<u64> {
        let wanted = s.wants_hands();
        if wanted != self.hands_on {
            // Switched on or off: start from resting arms, forget old hands.
            self.hands_on = wanted;
            self.animator.reset();
            if let Some(w) = &self.hands {
                w.reset();
            }
        }
        if !wanted {
            return None;
        }
        let stale = self.hands.as_ref().is_some_and(|w| w.state() == HandsState::Unavailable && w.started.elapsed() > HAND_RETRY);
        if self.hands.is_none() || stale {
            self.hands = Some(HandWorker::with_factory((self.hand_engine)()));
        }
        self.frame_seq += 1;
        self.hands.as_ref()?.submit(frame, self.frame_seq, &s.hands);
        Some(self.frame_seq)
    }

    fn avatar_for(&mut self, s: &FaceSettings) -> Avatar {
        let default_id = match s.mode {
            FaceMode::Anime => "preset:sakura",
            FaceMode::Character => "preset:mochi",
            _ => "preset:nova",
        };
        let id = s.avatars.for_mode(s.mode).unwrap_or(default_id).to_string();
        let version = avatar::LIBRARY_VERSION.load(Ordering::Relaxed);
        if let Some((cid, cv, a)) = &self.avatar {
            if *cid == id && *cv == version {
                return a.clone();
            }
        }
        let a = avatar::resolve(&id).or_else(|| avatar::resolve(default_id)).unwrap_or_default();
        self.avatar = Some((id, version, a.clone()));
        a
    }

    /// Transform one camera frame. `mirror` says the result will be shown mirrored.
    pub fn process(&mut self, frame: &Frame, s: &FaceSettings, mirror: bool) -> FaceOutput {
        let now = Instant::now();
        let time = now.duration_since(self.t0).as_secs_f32();
        let dt = self.last_time.map(|t| now.duration_since(t).as_secs_f32()).unwrap_or(1.0 / 30.0).clamp(0.0, 0.5);
        self.last_time = Some(now);
        let (w, h) = (frame.width, frame.height);

        // ---- hands start first, on their own thread, while the face is tracked here
        let hand_seq = self.submit_hands(frame, s);

        // ---- tracking
        let mut status_track = TrackState::Off;
        let mut engine = None;
        let mut error = None;
        let mut track_ms = 0.0;
        let mut tracked: Option<TrackedFace> = None;
        if s.needs_tracking() {
            self.ensure_tracker(s.engine);
            match &mut self.tracker {
                TrackerSlot::Ready(t) => {
                    if self.shared.take_calibration() {
                        t.calibrate();
                    }
                    tracked = t.update(frame, now, s.smoothing);
                    // Only an accepted calibration counts (one taken while looking away is
                    // ignored).
                    self.calibrated = t.is_calibrated();
                    track_ms = t.engine_ms;
                    engine = Some(t.engine_name().to_string());
                    status_track = match &tracked {
                        None => TrackState::Searching,
                        Some(f) if f.lost_for == 0.0 => TrackState::Tracking,
                        Some(f) if f.lost_for <= HOLD => TrackState::Holding,
                        Some(_) => TrackState::Lost,
                    };
                }
                TrackerSlot::Loading(..) | TrackerSlot::None => status_track = TrackState::Loading,
                TrackerSlot::Failed(_, e, _) => {
                    status_track = TrackState::Unavailable;
                    error = Some(e.clone());
                }
            }
        }
        if let Some(f) = tracked.as_ref().filter(|f| f.lost_for == 0.0) {
            self.size_ref = if self.size_ref <= 0.0 { f.pose.size } else { self.size_ref + (f.pose.size - self.size_ref) * (dt / 6.0).min(1.0) };
            self.last_face = Some(f.clone());
        }
        let tracking_unavailable = matches!(status_track, TrackState::Unavailable | TrackState::Loading);
        let hands_frame: Option<HandsFrame> = match (hand_seq, &self.hands) {
            (Some(seq), Some(worker)) => Some(worker.wait(seq, (now + HAND_BUDGET).min(Instant::now() + HAND_GRACE))),
            _ => None,
        };

        // ---- render
        let r0 = Instant::now();
        let mut showing = Showing::Camera;
        let (key, out): (Shown, Option<(Frame, Option<Vec<u8>>, bool)>) = if s.mode.is_avatar() {
            let shield = s.shielded();
            let face_usable = tracked.as_ref().filter(|f| f.lost_for <= HOLD + TO_IDLE).cloned();
            let raw_fallback = !shield && (tracking_unavailable && status_track != TrackState::Loading || (s.placement == AvatarPlacement::Face && face_usable.as_ref().is_none_or(|f| f.lost_for > HOLD)));
            // While models load, Character placement already shows the idle avatar.
            let raw_fallback = raw_fallback || (!shield && status_track == TrackState::Loading && s.placement == AvatarPlacement::Face);
            if raw_fallback {
                showing = Showing::Fallback;
                (Shown::Raw, None)
            } else {
                let mut a = self.avatar_for(s);
                s.backdrop.apply(&mut a);
                let face_place = s.placement == AvatarPlacement::Face && face_usable.as_ref().is_some_and(|f| f.lost_for <= HOLD);
                let placement = if face_place { AvatarPlacement::Face } else { AvatarPlacement::Character };
                let (pose, expr, idle) = self.avatar_pose(&a, face_usable.as_ref(), placement, w, h, s, time);
                showing = if idle { Showing::Idle } else { Showing::Avatar };
                let camera_bg = if placement == AvatarPlacement::Face {
                    // Camera effects still apply to the room around the avatar.
                    let p = self.camera_params(s, false);
                    if p.any() {
                        let mut d = frame.data.clone();
                        self.effects.apply(&mut d, w, h, &EffectParams { anime_eyes: 0.0, smooth_skin: 0.0, ..p }, None);
                        Some(Frame::new(w, h, d))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let opts = RenderOptions { placement, outlines: s.effects.outlines, overlays: s.effects.animated_expressions, mirror, time };
                let cam = if placement == AvatarPlacement::Face { Some(camera_bg.as_ref().unwrap_or(frame)) } else { None };
                let arms = hands_frame.as_ref().map(|hf| {
                    // The real head, for where the hands are relative to it and how far away.
                    let face = tracked.as_ref().filter(|f| f.lost_for == 0.0).or(self.last_face.as_ref()).map(|f| (f.pose.center, f.pose.size / f.pose.pitch.cos().max(0.6) / 1.62 * 1.1));
                    let lag = hf.captured_at.map_or(0.0, |c| frame.captured_at.saturating_duration_since(c).as_secs_f32());
                    let rig = ArmRig::for_avatar(&a);
                    self.animator.update(&AnimInput {
                        hands: &hf.hands,
                        face,
                        frame: (w, h),
                        placement,
                        head: (pose.center, pose.radius),
                        head_angles: (pose.yaw, pose.pitch, pose.roll),
                        rig: &rig,
                        settings: &s.hands,
                        dt,
                        time,
                        lag,
                    })
                });
                let rendered = self.renderer.render_with_hands(&a, pose, expr, &opts, arms.as_ref(), w, h, cam);
                let id = a.id.clone();
                match rendered {
                    Some((f, cov)) => (Shown::Avatar(id, placement), Some((f, Some(cov), placement == AvatarPlacement::Character))),
                    // Allocation failure: never show the real face when shielded.
                    None if shield => (Shown::Avatar(id, placement), Some((Frame::new(w, h, [24u8, 20, 20, 255].repeat((w * h) as usize)), None, true))),
                    None => (Shown::Raw, None),
                }
            }
        } else {
            let p = self.camera_params(s, true);
            let face_now = tracked.as_ref().filter(|f| f.lost_for < 0.15);
            let overlay = s.effects.animated_expressions && face_now.is_some();
            if !p.any() && !overlay {
                (Shown::Raw, None)
            } else {
                showing = Showing::Effects;
                let mut d = frame.data.clone();
                self.effects.apply(&mut d, w, h, &p, face_now.map(|f| &f.regions));
                if let Some(f) = face_now.filter(|_| overlay) {
                    let up = Vec2::new(0.0, -1.0).rotate(f.pose.roll);
                    let r = f.pose.size / 1.62 * 1.1;
                    let e = f.expression.amplified(s.expressiveness);
                    overlay_on_frame(&mut d, w, h, f.pose.center + up * (r * 0.15), r, up, &e, time, mirror);
                }
                (Shown::Camera(s.mode), Some((Frame::new(w, h, d), None, false)))
            }
        };
        let render_ms = r0.elapsed().as_secs_f32() * 1000.0;

        // ---- cross-fade between what was shown and what is shown now
        if key != self.shown {
            let from = match self.shown {
                Shown::Raw => None,
                _ => self.last_out.clone(),
            };
            // Fading from the raw camera: the current frame is the best "before" picture. With
            // the privacy shield the switch to the avatar is a cut, so the real camera never
            // shows through.
            let from = if s.shielded() && matches!(key, Shown::Avatar(..)) && matches!(self.shown, Shown::Raw | Shown::Camera(_)) {
                None
            } else {
                from.or_else(|| (self.shown == Shown::Raw).then(|| Arc::new(Frame::new(w, h, frame.data.clone()))))
            };
            self.fade = from.filter(|f| f.width == w && f.height == h).map(|f| (f, now));
            self.shown = key.clone();
        }
        let mut result = out;
        if let Some((from, t0)) = &self.fade {
            let t = now.duration_since(*t0).as_secs_f32() / FADE;
            if t >= 1.0 {
                self.fade = None;
            } else {
                let k = smoothstep(0.0, 1.0, t);
                let (mut f, cov, complete) = result.take().unwrap_or_else(|| (Frame::new(w, h, frame.data.clone()), None, false));
                let a = (k * 256.0) as u32;
                for (d, s) in f.data.chunks_exact_mut(4).zip(from.data.chunks_exact(4)) {
                    for c in 0..3 {
                        d[c] = ((s[c] as u32 * (256 - a) + d[c] as u32 * a) >> 8) as u8;
                    }
                }
                result = Some((f, cov, complete));
            }
        }

        // ---- stats
        self.frames += 1;
        let win = now.duration_since(self.window).as_secs_f32();
        if win >= 1.0 {
            self.fps = self.frames as f32 / win;
            self.frames = 0;
            self.window = now;
        }
        {
            let mut st = self.shared.status.lock();
            let face = tracked.as_ref().filter(|f| f.lost_for == 0.0);
            *st = FaceStatus {
                active: true,
                mode: s.mode,
                engine: engine.or_else(|| st.engine.clone()),
                tracking: status_track,
                showing,
                fps: self.fps,
                track_ms: if st.track_ms > 0.0 { st.track_ms * 0.85 + track_ms * 0.15 } else { track_ms },
                render_ms: if st.render_ms > 0.0 { st.render_ms * 0.85 + render_ms * 0.15 } else { render_ms },
                error,
                confidence: face.map_or(0.0, |f| f.score),
                expression: face.map(|f| f.expression),
                yaw: face.map_or(0.0, |f| f.pose.yaw.to_degrees()),
                pitch: face.map_or(0.0, |f| f.pose.pitch.to_degrees()),
                roll: face.map_or(0.0, |f| f.pose.roll.to_degrees()),
                calibrated: self.calibrated,
                hands: match (&hands_frame, &self.hands) {
                    (Some(hf), Some(worker)) => HandsStatus::from_worker(worker, hf),
                    _ => HandsStatus::default(),
                },
            };
        }

        match result {
            None => {
                self.last_out = None;
                FaceOutput::Passthrough
            }
            Some((mut f, coverage, complete)) => {
                f.captured_at = frame.captured_at;
                let f = Arc::new(f);
                self.last_out = Some(f.clone());
                FaceOutput::Processed { frame: f, coverage, complete }
            }
        }
    }

    /// Camera-picture effect strengths for the current settings (Cartoon mode adds its look).
    fn camera_params(&self, s: &FaceSettings, face_effects: bool) -> EffectParams {
        let e = &s.effects;
        let mut p = EffectParams {
            anime_eyes: if face_effects { e.anime_eyes } else { 0.0 },
            cartoon: e.cartoon_shading,
            smooth_skin: if face_effects { e.smooth_skin } else { 0.0 },
            enhance: e.enhance,
            lighting: e.lighting,
            outlines: if e.outlines { 0.8 } else { 0.0 },
        };
        if s.mode == FaceMode::Cartoon {
            let k = s.cartoon_strength.max(0.05);
            p.cartoon = p.cartoon.max(k);
            p.outlines = p.outlines.max(0.5 + 0.5 * k);
            if face_effects {
                p.anime_eyes = p.anime_eyes.max(0.35 * k);
                p.smooth_skin = p.smooth_skin.max(0.5 * k);
            }
        }
        p
    }

    /// The avatar's pose and expression for this frame. Returns `idle = true` when no face
    /// drives it.
    #[allow(clippy::too_many_arguments)]
    fn avatar_pose(&self, a: &Avatar, face: Option<&TrackedFace>, placement: AvatarPlacement, w: u32, h: u32, s: &FaceSettings, time: f32) -> (AvatarPose, Expression, bool) {
        let (fw, fh) = (w as f32, h as f32);
        let idle_pose = AvatarPose {
            yaw: 0.09 * (time * 0.45).sin(),
            pitch: 0.04 * (time * 0.6 + 1.0).sin(),
            roll: 0.035 * (time * 0.33).sin(),
            center: Vec2::new(fw * 0.5, fh * 0.42 + (time * 1.6).sin() * fh * 0.004),
            radius: fh * 0.2,
        };
        let idle_expr = Expression { blink_a: idle_blink(time), blink_b: idle_blink(time), ..Default::default() };
        let Some(f) = face else {
            // Never seen (or long gone): idle.
            return (idle_pose, idle_expr, true);
        };
        let expr = link_eyes(f.expression.amplified(s.expressiveness), f.pose.yaw);
        // Past the hold, ease into the idle animation.
        let hold_t = (f.lost_for / HOLD).min(1.0);
        let idle_k = smoothstep(HOLD, HOLD + TO_IDLE, f.lost_for);
        let expr = if f.lost_for > 0.0 { expr.relax(hold_t) } else { expr };
        // Past these the tracker is unreliable and a drawn head breaks up (hair and mouth
        // slide off the silhouette); a real head rarely goes further while still tracked.
        let mut p = f.pose;
        p.yaw = p.yaw.clamp(-MAX_YAW, MAX_YAW);
        p.pitch = p.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        p.roll = p.roll.clamp(-MAX_ROLL, MAX_ROLL);
        let tracked = if placement == AvatarPlacement::Face {
            // Cover the real head: scale from the face height (pitch-corrected), and pin the
            // avatar's eyes onto the user's eyes.
            let radius = p.size / p.pitch.cos().max(0.6) / 1.62 * 1.1;
            let eyes = f.regions.eye_center_a().mid(f.regions.eye_center_b());
            let anchor = avatar::eye_anchor(a, p.yaw, p.pitch, p.roll);
            AvatarPose { yaw: p.yaw, pitch: p.pitch, roll: p.roll, center: eyes - anchor * radius, radius }
        } else {
            // A presenter framing that follows you: leaning in grows the character, moving
            // sideways shifts it a little.
            let lean = if self.size_ref > 0.0 { (p.size / self.size_ref).powf(0.6).clamp(0.85, 1.25) } else { 1.0 };
            let dx = ((p.center.x - fw * 0.5) / fw).clamp(-0.5, 0.5) * 0.3 * fw;
            let dy = ((p.center.y - fh * 0.45) / fh).clamp(-0.5, 0.5) * 0.18 * fh;
            AvatarPose { yaw: p.yaw, pitch: p.pitch, roll: p.roll, center: idle_pose.center + Vec2::new(dx, dy), radius: idle_pose.radius * lean }
        };
        if idle_k <= 0.0 {
            return (tracked, expr, false);
        }
        let pose = AvatarPose {
            yaw: mix(tracked.yaw, idle_pose.yaw, idle_k),
            pitch: mix(tracked.pitch, idle_pose.pitch, idle_k),
            roll: mix(tracked.roll, idle_pose.roll, idle_k),
            center: tracked.center.lerp(idle_pose.center, idle_k),
            radius: mix(tracked.radius, idle_pose.radius, idle_k),
        };
        let e = Expression { blink_a: expr.blink_a.max(idle_expr.blink_a * idle_k), blink_b: expr.blink_b.max(idle_expr.blink_b * idle_k), ..expr };
        (pose, e, idle_k >= 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::detection::{FaceObservation, LandmarkEngine};
    use crate::face::expression::tests_support::synthetic_face;

    struct Scripted {
        present: Arc<AtomicBool>,
    }
    impl LandmarkEngine for Scripted {
        fn name(&self) -> &'static str {
            "scripted"
        }
        fn detect(&mut self, _f: &Frame) -> Option<FaceObservation> {
            self.present.load(Ordering::Relaxed).then(|| FaceObservation { score: 0.9, regions: synthetic_face(), angles: None })
        }
        fn reset(&mut self) {}
    }

    fn pipeline(present: bool) -> (FacePipeline, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(present));
        let mut p = FacePipeline::new(FaceShared::new());
        p.tracker = TrackerSlot::Ready(FaceTracker::with_engine(Box::new(Scripted { present: flag.clone() }), TrackingEngine::Auto));
        // No hand models in unit tests: hands run but find nothing to load.
        p.set_hand_engine(|| Box::new(|| Err("no hand models in tests".to_string())));
        (p, flag)
    }

    /// A hand engine that always sees the subject's right hand raised beside the head (on
    /// the image left of the 640×480 synthetic face).
    fn raised_right_hand() -> EngineFactory {
        use crate::face::hand_tracking::tests_support::{observation, Scripted as Hands};
        use crate::face::hand_tracking::HandEngine;
        Box::new(|| Ok(Box::new(Hands(Arc::new(Mutex::new(vec![observation(Vec2::new(170.0, 250.0), 70.0, 0.95)])))) as Box<dyn HandEngine>))
    }

    /// Pixels in the frame's upper-left area (beside the avatar's head, where only the
    /// backdrop shows unless an arm is raised) that differ between two frames.
    fn upper_left_changes(a: &Frame, b: &Frame) -> usize {
        let mut n = 0;
        for y in 0..320u32 {
            for x in 0..235u32 {
                let i = ((y * a.width + x) * 4) as usize;
                let d: i32 = (0..3).map(|c| (a.data[i + c] as i32 - b.data[i + c] as i32).abs()).sum();
                n += (d > 60) as usize;
            }
        }
        n
    }

    fn cam(w: u32, h: u32, v: u8) -> Frame {
        Frame::new(w, h, [v, v, v, 255].repeat((w * h) as usize))
    }

    #[test]
    fn original_mode_without_effects_passes_through() {
        let (mut p, _) = pipeline(true);
        let s = FaceSettings::default();
        assert!(matches!(p.process(&cam(64, 48, 100), &s, false), FaceOutput::Passthrough));
    }

    #[test]
    fn avatar_mode_renders_and_falls_back_when_the_face_is_gone() {
        let (mut p, present) = pipeline(true);
        let s = FaceSettings { mode: FaceMode::Avatar3d, placement: AvatarPlacement::Face, ..Default::default() };
        let f = cam(160, 120, 90);
        for _ in 0..3 {
            assert!(matches!(p.process(&f, &s, false), FaceOutput::Processed { .. }));
        }
        assert_eq!(p.shared.status().showing, Showing::Avatar);
        // Face gone for longer than the hold: Face placement shows the real camera again.
        present.store(false, Ordering::Relaxed);
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(260));
            let _ = p.process(&f, &s, false);
        }
        assert_eq!(p.shared.status().showing, Showing::Fallback);
        // ...unless the privacy shield is on: then the avatar stays (idling on its backdrop).
        let shielded = FaceSettings { privacy_shield: true, ..s.clone() };
        let out = p.process(&f, &shielded, false);
        let FaceOutput::Processed { frame, .. } = out else { panic!("shield must never pass the camera through") };
        assert!(frame.data.chunks_exact(4).any(|px| px[0] != 90), "camera not shown");
    }

    #[test]
    fn character_placement_idles_without_a_face() {
        let (mut p, _) = pipeline(false);
        let s = FaceSettings { mode: FaceMode::Character, ..Default::default() };
        let out = p.process(&cam(160, 120, 40), &s, false);
        let FaceOutput::Processed { coverage, complete, .. } = out else { panic!("expected avatar") };
        assert!(complete && coverage.is_some());
        assert_eq!(p.shared.status().showing, Showing::Idle);
    }

    #[test]
    fn mode_switch_cross_fades() {
        let (mut p, _) = pipeline(true);
        let f = cam(160, 120, 200);
        let anime = FaceSettings { mode: FaceMode::Anime, ..Default::default() };
        let _ = p.process(&f, &anime, false);
        // Let the fade-in from the camera finish.
        p.fade = None;
        let _ = p.process(&f, &anime, false);
        // Switch to the raw camera: the first frame after the switch is a blend, not the
        // plain camera.
        let out = p.process(&f, &FaceSettings::default(), false);
        let FaceOutput::Processed { frame, .. } = out else { panic!("expected a cross-fade frame") };
        assert!(frame.data.chunks_exact(4).any(|px| px[0] != 200));
        p.fade = p.fade.take().map(|(f, t)| (f, t - Duration::from_secs(1)));
        assert!(matches!(p.process(&f, &FaceSettings::default(), false), FaceOutput::Passthrough));
    }

    #[test]
    fn cartoon_mode_processes_without_a_face() {
        let (mut p, _) = pipeline(false);
        let s = FaceSettings { mode: FaceMode::Cartoon, ..Default::default() };
        let mut d = vec![0u8; 160 * 120 * 4];
        for (i, px) in d.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[(i % 160) as u8, (i / 160) as u8 * 2, 128, 255]);
        }
        let f = Frame::new(160, 120, d);
        assert!(matches!(p.process(&f, &s, false), FaceOutput::Processed { .. }));
        assert_eq!(p.shared.status().showing, Showing::Effects);
    }

    #[test]
    fn a_tracked_hand_raises_the_avatars_arm() {
        let f = cam(640, 480, 60);
        let run = |enabled: bool| {
            let (mut p, _) = pipeline(true);
            p.set_hand_engine(raised_right_hand);
            let mut s = FaceSettings { mode: FaceMode::Character, ..Default::default() };
            s.hands.enabled = enabled;
            let mut last = None;
            for _ in 0..24 {
                std::thread::sleep(Duration::from_millis(12));
                if let FaceOutput::Processed { frame, .. } = p.process(&f, &s, false) {
                    last = Some(frame);
                }
            }
            (last.expect("avatar frames"), p.shared.status())
        };
        let (with_hands, st) = run(true);
        assert_eq!(st.hands.state, HandsState::Tracking);
        assert_eq!(st.hands.engine.as_deref(), Some("scripted hands"));
        let right = st.hands.right.expect("right hand reported");
        assert_eq!(right.fingers, 5, "open hand: {right:?}");
        assert!(st.hands.left.is_none());
        let (without, st) = run(false);
        assert_eq!(st.hands.state, HandsState::Off);
        if let Some(dir) = std::env::var_os("MERO_FACE_PREVIEW_OUT") {
            for (name, f) in [("pipeline-hands.png", &with_hands), ("pipeline-nohands.png", &without)] {
                let rgba: Vec<u8> = f.data.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
                let mut png = Vec::new();
                use image::ImageEncoder;
                image::codecs::png::PngEncoder::new(&mut png).write_image(&rgba, f.width, f.height, image::ExtendedColorType::Rgba8).unwrap();
                std::fs::write(std::path::Path::new(&dir).join(name), png).unwrap();
            }
        }
        let changed = upper_left_changes(&with_hands, &without);
        assert!(changed > 1500, "the avatar's right arm and hand go up beside its head ({changed} px changed)");
    }

    #[test]
    fn hand_tracking_failure_keeps_the_avatar_running() {
        let (mut p, _) = pipeline(true);
        let s = FaceSettings { mode: FaceMode::Avatar3d, placement: AvatarPlacement::Character, ..Default::default() };
        let f = cam(160, 120, 90);
        let t = Instant::now();
        for _ in 0..5 {
            assert!(matches!(p.process(&f, &s, false), FaceOutput::Processed { .. }));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.elapsed() < Duration::from_secs(3), "never blocks on the failed hand tracker");
        let st = p.shared.status();
        assert_eq!(st.showing, Showing::Avatar);
        assert_eq!(st.hands.state, HandsState::Unavailable);
        assert!(st.hands.error.is_some());
        // Hands off: the status says so.
        let off = FaceSettings { hands: crate::face::hand_tracking::HandSettings { enabled: false, ..Default::default() }, ..s };
        let _ = p.process(&f, &off, false);
        assert_eq!(p.shared.status().hands.state, HandsState::Off);
    }

    #[test]
    fn eyes_link_unless_winking_and_follow_the_near_eye_when_turned() {
        let e = |a: f32, b: f32| Expression { blink_a: a, blink_b: b, ..Default::default() };
        let x = link_eyes(e(0.8, 0.7), 0.0);
        assert!((x.blink_a - x.blink_b).abs() < 1e-4, "similar blinks are shared");
        let w = link_eyes(e(1.0, 0.0), 0.0);
        assert!(w.blink_a > 0.9 && w.blink_b < 0.1, "a clear wink survives when facing the camera");
        let t = link_eyes(e(0.0, 1.0), 0.6);
        assert!(t.blink_a < 0.1 && t.blink_b < 0.1, "turned right: the near (a) eye is open, so both are");
    }

    #[test]
    fn idle_blinks_periodically() {
        assert!(idle_blink(0.1) > 0.99);
        assert!(idle_blink(1.5) < 0.01);
    }
}
