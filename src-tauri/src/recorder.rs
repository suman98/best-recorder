//! Recording engine: owns the capture sources, runs the real-time compositor loop, drives the
//! session state machine and turns every pause into a finalized checkpoint.
//!
//! Threads:
//! * capture threads (ScreenCaptureKit / camera / cpal) publish into frame slots / WAV sinks
//! * `compositor` renders the scene at the recording frame rate and feeds the encoder
//! * `preview` downscales + JPEG-encodes frames for the UI (never blocks recording)
//! * `supervisor` watches device health and reacts to failures
//! * one short-lived `finalize` thread per segment (encoder flush, mux, thumbnail, manifest)

use crate::audio::{InputCapture, InputShared};
use crate::camera::{CameraCapture, DeviceStatus};
use crate::capture::{CaptureTarget, ScreenCapture, ScreenCaptureOptions, SystemAudioCapture};
use crate::camera_fx::FxProcessor;
use crate::face::pipeline::{FaceOutput, FacePipeline, FaceShared};
use crate::face::{AvatarPlacement, FaceSettings};
use crate::compositor::{compute_scene, parse_hex_bgra, Background, CameraBackground, CameraInput, Layout, Renderer, SceneAnimator, ScreenFit, ScreenInput};
use crate::encoder::{self, FfmpegInfo, FrameBuf, SegmentEncoder};
use crate::error::{AppError, AppResult};
use crate::frame::{Frame, FrameSlot};
use crate::segments::{Canvas, LayoutEvent, RecordingMode, Segment, SegmentStatus, SessionManifest};
use crate::storage;
use crate::tracking::{SmartViewport, TrackingSettings};
use crate::tracks::{camera_track_size, screen_track_size, track_files, TrackSpec, TrackWriter};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};

pub const PREVIEW_FRAME: u8 = 1;
pub const PREVIEW_SCREEN_THUMB: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecorderState {
    Idle,
    Preparing,
    Recording,
    Pausing,
    Paused,
    Resuming,
    Stopping,
    Processing,
    Exporting,
    Completed,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StudioConfig {
    pub mode: RecordingMode,
    pub screen: Option<CaptureTarget>,
    pub camera_id: Option<String>,
    /// Requested camera height (720 / 1080).
    pub camera_resolution: u32,
    pub mic_enabled: bool,
    pub mic_id: Option<String>,
    pub mic_gain: f32,
    /// Remove steady background noise (fans, hum, hiss) from the microphone.
    pub noise_suppression: bool,
    pub system_audio: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub show_cursor: bool,
    /// Hold the mouse button still, then move: draws a laser pointer into the video.
    pub laser_pointer: bool,
    pub hide_self: bool,
    /// Delay applied to the audio when muxing, to line lips up with a camera that delivers
    /// frames later than the microphone (milliseconds, may be negative).
    pub audio_delay_ms: i32,
    /// Also record the raw screen and camera so checkpoints can be re-laid-out later.
    pub editable_tracks: bool,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            mode: RecordingMode::Screen,
            screen: None,
            camera_id: None,
            camera_resolution: 720,
            mic_enabled: true,
            mic_id: None,
            mic_gain: 1.0,
            noise_suppression: true,
            system_audio: false,
            width: 1920,
            height: 1080,
            fps: 30,
            show_cursor: true,
            laser_pointer: true,
            hide_self: true,
            audio_delay_ms: 0,
            editable_tracks: true,
        }
    }
}

impl StudioConfig {
    fn sanitized(mut self) -> Self {
        self.fps = self.fps.clamp(10, 60);
        self.width = (self.width.clamp(320, 3840)) & !1;
        self.height = (self.height.clamp(320, 3840)) & !1;
        self.mic_gain = self.mic_gain.clamp(0.0, 4.0);
        self.camera_resolution = if self.camera_resolution >= 1080 { 1080 } else { 720 };
        self.audio_delay_ms = self.audio_delay_ms.clamp(-500, 500);
        self
    }
    fn wants_screen(&self) -> bool {
        self.mode != RecordingMode::Camera && self.screen.is_some()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceState {
    pub active: bool,
    pub status: Option<String>,
    pub error: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcesStatus {
    pub screen: SourceState,
    pub camera: SourceState,
    pub microphone: SourceState,
    pub system_audio: SourceState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStatus {
    pub state: RecorderState,
    pub session_id: Option<String>,
    /// Seconds of finished checkpoints in this session.
    pub recorded_secs: f64,
    /// Seconds of the segment currently being recorded.
    pub active_secs: f64,
    pub segment_count: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportInfo {
    pub source_width: u32,
    pub source_height: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub cursor: Option<(f64, f64)>,
    pub follow: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Meters {
    microphone: f32,
    system_audio: f32,
    render_fps: f32,
    dropped_frames: u64,
}

struct LayoutCtl {
    layout: Layout,
    animate: bool,
    version: u64,
}

struct ActiveSegment {
    id: String,
    number: u32,
    t0: Instant,
    fps: u32,
    width: u32,
    height: u32,
    frames: u64,
    duplicated: u64,
    encoder: Option<SegmentEncoder>,
    raw_video: PathBuf,
    raw_audio: Vec<PathBuf>,
    thumb: PathBuf,
    thumb_done: bool,
    layout_events: Vec<LayoutEvent>,
    failed: bool,
    tracks: Option<TrackWriter>,
    audio_delay_ms: i32,
}

struct Shared {
    config: RwLock<StudioConfig>,
    layout: Mutex<LayoutCtl>,
    tracking: RwLock<TrackingSettings>,
    screen_slot: RwLock<Option<Arc<FrameSlot>>>,
    camera_slot: RwLock<Option<Arc<FrameSlot>>>,
    /// Camera frames with face transformation and the background effect applied (filled by
    /// `camera_fx_loop`).
    camera_fx_slot: Arc<FrameSlot>,
    /// Face-transformed camera frames before the background effect (for the source tracks).
    face_slot: Arc<FrameSlot>,
    face: Arc<FaceShared>,
    mic: RwLock<Option<Arc<InputShared>>>,
    system: RwLock<Option<Arc<InputShared>>>,
    preview: Mutex<Option<Channel<InvokeResponseBody>>>,
    active: Mutex<Option<ActiveSegment>>,
    quit: AtomicBool,
}

#[derive(Default)]
struct Sources {
    screen: Option<ScreenCapture>,
    screen_error: Option<String>,
    camera: Option<CameraCapture>,
    camera_error: Option<String>,
    mic: Option<InputCapture>,
    mic_error: Option<String>,
    system: Option<SystemAudioCapture>,
    system_error: Option<String>,
}

struct RecCtl {
    state: RecorderState,
    session_id: Option<String>,
    session_dir: Option<PathBuf>,
    error: Option<String>,
    recorded_secs: f64,
    segment_count: usize,
}

enum Control {
    Failure(String),
}

pub struct Engine {
    app: AppHandle,
    ffmpeg: RwLock<Option<FfmpegInfo>>,
    ffmpeg_error: RwLock<Option<String>>,
    shared: Arc<Shared>,
    sources: Mutex<Sources>,
    rec: Mutex<RecCtl>,
    pending: Arc<(Mutex<usize>, Condvar)>,
    self_exclusion_applied: AtomicBool,
    /// The window is closed: capture devices are released until it opens again.
    suspended: AtomicBool,
    /// Held while a session is open, so macOS doesn't throttle the app mid-recording.
    keep_awake: Mutex<Option<crate::platform::KeepAwake>>,
}

fn emit<S: Serialize + Clone>(app: &AppHandle, event: &str, payload: S) {
    if let Err(e) = app.emit(event, payload) {
        log::debug!("emit {event} failed: {e}");
    }
}

impl Engine {
    pub fn new(app: AppHandle) -> Arc<Self> {
        let shared = Arc::new(Shared {
            config: RwLock::new(StudioConfig::default()),
            layout: Mutex::new(LayoutCtl { layout: Layout::default(), animate: false, version: 1 }),
            tracking: RwLock::new(TrackingSettings::default()),
            screen_slot: RwLock::new(None),
            camera_slot: RwLock::new(None),
            camera_fx_slot: FrameSlot::new(),
            face_slot: FrameSlot::new(),
            face: FaceShared::new(),
            mic: RwLock::new(None),
            system: RwLock::new(None),
            preview: Mutex::new(None),
            active: Mutex::new(None),
            quit: AtomicBool::new(false),
        });
        let (ctl_tx, ctl_rx) = unbounded();
        let engine = Arc::new(Self {
            app: app.clone(),
            ffmpeg: RwLock::new(None),
            ffmpeg_error: RwLock::new(None),
            shared: shared.clone(),
            sources: Mutex::new(Sources::default()),
            rec: Mutex::new(RecCtl {
                state: RecorderState::Idle,
                session_id: None,
                session_dir: None,
                error: None,
                recorded_secs: 0.0,
                segment_count: 0,
            }),
            pending: Arc::new((Mutex::new(0), Condvar::new())),
            self_exclusion_applied: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            keep_awake: Mutex::new(None),
        });

        let (s, a, c) = (shared.clone(), app.clone(), ctl_tx);
        std::thread::Builder::new().name("compositor".into()).spawn(move || compositor_loop(s, a, c)).expect("compositor thread");
        let s = shared.clone();
        std::thread::Builder::new().name("camera-fx".into()).spawn(move || camera_fx_loop(s)).expect("camera fx thread");
        let weak = Arc::downgrade(&engine);
        std::thread::Builder::new().name("supervisor".into()).spawn(move || supervisor_loop(weak, ctl_rx)).expect("supervisor thread");
        engine
    }

    /// Detect ffmpeg and recover segments left behind by a crash. Runs in the background.
    pub fn initialize(self: &Arc<Self>) {
        match encoder::detect() {
            Ok(info) => {
                log::info!("ffmpeg: {} at {} (hw: {:?})", info.version, info.ffmpeg.display(), info.hardware);
                *self.ffmpeg.write() = Some(info);
            }
            Err(e) => *self.ffmpeg_error.write() = Some(e.to_string()),
        }
        if let Err(e) = storage::ensure_dirs() {
            log::error!("storage: {e}");
        }
        if let Some(info) = self.ffmpeg.read().clone() {
            recover_sessions(&info);
        }
        emit(&self.app, "app://ready", true);
    }

    pub fn ffmpeg(&self) -> Option<FfmpegInfo> {
        self.ffmpeg.read().clone()
    }
    pub fn ffmpeg_error(&self) -> Option<String> {
        self.ffmpeg_error.read().clone()
    }

    pub fn state(&self) -> RecorderState {
        self.rec.lock().state
    }

    pub fn is_capturing(&self) -> bool {
        matches!(
            self.state(),
            RecorderState::Preparing | RecorderState::Recording | RecorderState::Pausing | RecorderState::Paused | RecorderState::Resuming | RecorderState::Stopping
        )
    }

    // ---------------------------------------------------------------- sources

    pub fn configure(&self, next: StudioConfig) -> AppResult<SourcesStatus> {
        let next = next.sanitized();
        let prev = self.shared.config.read().clone();
        let capturing = self.is_capturing();
        if self.suspended.load(Ordering::Relaxed) && !capturing {
            // Remember the settings; the devices open when the window does.
            *self.shared.config.write() = next;
            return Ok(self.sources_status());
        }
        if capturing {
            // While a session is open only live-adjustable settings may change, so every
            // checkpoint shares the same frame rate and sources. The mode (and with it the
            // canvas) may change between checkpoints, i.e. while paused; export fits every
            // checkpoint into one output size.
            let paused = self.state() == RecorderState::Paused;
            let canvas_changed = prev.mode != next.mode || prev.width != next.width || prev.height != next.height;
            if canvas_changed && !paused {
                return Err(AppError::InvalidState("pause the recording to switch modes".into()));
            }
            let locked = prev.screen != next.screen
                || prev.fps != next.fps
                || prev.mic_enabled != next.mic_enabled
                || prev.mic_id != next.mic_id
                || prev.system_audio != next.system_audio;
            if locked {
                return Err(AppError::InvalidState("stop the recording before changing sources, canvas or frame rate".into()));
            }
        }

        let mut src = self.sources.lock();

        // Screen
        let screen_changed = prev.screen != next.screen
            || prev.mode != next.mode
            || screen_capture_edge(&prev) != screen_capture_edge(&next)
            || prev.fps != next.fps
            || prev.show_cursor != next.show_cursor
            || prev.hide_self != next.hide_self
            || src.screen.is_none() != !next.wants_screen();
        if screen_changed || (next.wants_screen() && src.screen.is_none()) {
            src.screen = None;
            *self.shared.screen_slot.write() = None;
            src.screen_error = None;
            if next.wants_screen() {
                let opts = ScreenCaptureOptions {
                    target: next.screen.clone().unwrap(),
                    fps: next.fps,
                    show_cursor: next.show_cursor,
                    exclude_self: next.hide_self,
                    max_long_edge: screen_capture_edge(&next),
                };
                match ScreenCapture::start(opts) {
                    Ok(cap) => {
                        *self.shared.screen_slot.write() = Some(cap.slot.clone());
                        src.screen = Some(cap);
                    }
                    Err(e) => src.screen_error = Some(e.to_string()),
                }
            }
        }

        // Camera (may change while paused/recording: hot-swap device)
        let cam_changed = prev.camera_id != next.camera_id || prev.camera_resolution != next.camera_resolution;
        if cam_changed || (next.camera_id.is_some() && src.camera.is_none()) {
            src.camera = None;
            *self.shared.camera_slot.write() = None;
            src.camera_error = None;
            if let Some(id) = &next.camera_id {
                let h = next.camera_resolution;
                let w = h * 16 / 9;
                match CameraCapture::start(id, w, h) {
                    Ok(cam) => {
                        *self.shared.camera_slot.write() = Some(cam.slot.clone());
                        src.camera = Some(cam);
                    }
                    Err(e) => src.camera_error = Some(e.to_string()),
                }
            }
        }

        // Microphone
        let mic_changed = prev.mic_enabled != next.mic_enabled || prev.mic_id != next.mic_id;
        let mic_dead = src.mic.as_ref().map(|m| m.shared.failed.load(Ordering::Relaxed)).unwrap_or(false);
        if mic_changed || mic_dead || (next.mic_enabled && src.mic.is_none() && !capturing) {
            src.mic = None;
            *self.shared.mic.write() = None;
            src.mic_error = None;
            if next.mic_enabled {
                match InputCapture::start_mic(next.mic_id.as_deref(), next.mic_gain) {
                    Ok(m) => {
                        *self.shared.mic.write() = Some(m.shared.clone());
                        src.mic = Some(m);
                    }
                    Err(e) => src.mic_error = Some(e.to_string()),
                }
            }
        }
        if let Some(m) = &src.mic {
            m.shared.set_gain(next.mic_gain);
            m.shared.set_noise_suppression(next.noise_suppression);
        }

        // System audio
        if prev.system_audio != next.system_audio || (next.system_audio && src.system.is_none() && !capturing) {
            src.system = None;
            *self.shared.system.write() = None;
            src.system_error = None;
            if next.system_audio {
                match SystemAudioCapture::start() {
                    Ok(s) => {
                        *self.shared.system.write() = Some(s.shared.clone());
                        src.system = Some(s);
                    }
                    Err(e) => src.system_error = Some(e.to_string()),
                }
            }
        }

        if prev.hide_self != next.hide_self || !self.self_exclusion_applied.swap(true, Ordering::Relaxed) {
            crate::capture::exclude_own_windows(&self.app, next.hide_self);
        }
        *self.shared.config.write() = next;
        let status = sources_status(&src);
        drop(src);
        emit(&self.app, "studio://sources", status.clone());
        Ok(status)
    }

    pub fn sources_status(&self) -> SourcesStatus {
        sources_status(&self.sources.lock())
    }

    /// The window was closed: release the screen, camera and microphone (the camera light goes
    /// off and nothing runs in the background). A recording in progress keeps its devices;
    /// returns false then, and the caller may try again once it has finished.
    pub fn suspend_sources(&self) -> bool {
        if self.is_capturing() {
            return false;
        }
        self.suspended.store(true, Ordering::Relaxed);
        let mut src = self.sources.lock();
        src.screen = None;
        src.camera = None;
        src.mic = None;
        src.system = None;
        *self.shared.screen_slot.write() = None;
        *self.shared.camera_slot.write() = None;
        *self.shared.mic.write() = None;
        *self.shared.system.write() = None;
        log::info!("window closed: capture devices released");
        true
    }

    /// The window is back: reopen the sources from the current settings.
    pub fn resume_sources(&self) -> AppResult<SourcesStatus> {
        if !self.suspended.swap(false, Ordering::Relaxed) {
            return Ok(self.sources_status());
        }
        log::info!("window shown: reopening capture devices");
        let cfg = self.shared.config.read().clone();
        self.configure(cfg)
    }

    pub fn set_layout(&self, layout: Layout, animate: bool) {
        {
            let mut l = self.shared.layout.lock();
            l.layout = layout.clone();
            l.animate = animate;
            l.version += 1;
        }
        if let Some(a) = self.shared.active.lock().as_mut() {
            let t = a.t0.elapsed().as_secs_f64();
            // Coalesce bursts (e.g. dragging) into one event per 100 ms.
            if let Some(last) = a.layout_events.last_mut() {
                if t - last.t < 0.1 {
                    last.layout = layout;
                    return;
                }
            }
            a.layout_events.push(LayoutEvent { t, layout });
        }
    }

    pub fn layout(&self) -> Layout {
        self.shared.layout.lock().layout.clone()
    }

    pub fn face(&self) -> &Arc<FaceShared> {
        &self.shared.face
    }

    /// The live camera's raw frames, while a camera is open.
    pub fn camera_frames(&self) -> Option<Arc<FrameSlot>> {
        self.shared.camera_slot.read().clone()
    }

    pub fn set_face(&self, s: FaceSettings) {
        self.shared.face.set_settings(s);
    }

    pub fn set_tracking(&self, t: TrackingSettings) {
        *self.shared.tracking.write() = t;
    }

    pub fn set_preview(&self, ch: Option<Channel<InvokeResponseBody>>) {
        *self.shared.preview.lock() = ch;
    }

    // ---------------------------------------------------------------- state machine

    pub fn status(&self) -> RecorderStatus {
        let r = self.rec.lock();
        self.status_of(&r)
    }

    fn status_of(&self, r: &RecCtl) -> RecorderStatus {
        let active_secs = self.shared.active.lock().as_ref().map(|a| a.frames as f64 / a.fps as f64).unwrap_or(0.0);
        RecorderStatus {
            state: r.state,
            session_id: r.session_id.clone(),
            recorded_secs: r.recorded_secs,
            active_secs,
            segment_count: r.segment_count,
            error: r.error.clone(),
        }
    }

    /// Re-derives the session totals after checkpoints of the session being recorded were
    /// edited (e.g. one was deleted while paused), so the recording clock matches what is kept.
    pub fn session_edited(&self, m: &SessionManifest) {
        let mut r = self.rec.lock();
        if r.session_id.as_deref() != Some(m.id.as_str()) {
            return;
        }
        r.recorded_secs = m.segments.iter().filter(|s| s.status != SegmentStatus::Recording).map(|s| s.duration).sum();
        r.segment_count = m.segments.len();
        emit(&self.app, "recorder://state", self.status_of(&r));
    }

    fn set_state(&self, r: &mut RecCtl, s: RecorderState) {
        log::info!("recorder: {:?} -> {:?}", r.state, s);
        r.state = s;
        self.keep_awake_for(s);
        if s != RecorderState::Error {
            r.error = None;
        }
        emit(&self.app, "recorder://state", self.status_of(r));
    }

    /// App Nap throttles a background app's timers and threads, which shows up as stutter:
    /// while recording the app is almost always in the background.
    fn keep_awake_for(&self, s: RecorderState) {
        use RecorderState as S;
        let live = matches!(s, S::Preparing | S::Recording | S::Pausing | S::Paused | S::Resuming | S::Stopping | S::Processing);
        let mut k = self.keep_awake.lock();
        if live && k.is_none() {
            *k = Some(crate::platform::KeepAwake::begin("Recording video"));
        } else if !live {
            *k = None;
        }
    }

    fn fail(&self, r: &mut RecCtl, e: &AppError) {
        r.error = Some(e.to_string());
        r.state = RecorderState::Error;
        self.keep_awake_for(RecorderState::Error);
        emit(&self.app, "recorder://state", self.status_of(r));
    }

    pub fn start(&self) -> AppResult<RecorderStatus> {
        if self.suspended.load(Ordering::Relaxed) {
            self.resume_sources()?;
        }
        let mut r = self.rec.lock();
        if !matches!(r.state, RecorderState::Idle | RecorderState::Completed | RecorderState::Error) {
            return Err(AppError::InvalidState(format!("cannot start while {:?}", r.state)));
        }
        let info = self.ffmpeg().ok_or(AppError::FfmpegMissing)?;
        self.set_state(&mut r, RecorderState::Preparing);
        let cfg = self.shared.config.read().clone();
        let result = (|| -> AppResult<()> {
            let have_screen = self.shared.screen_slot.read().is_some();
            let have_camera = self.shared.camera_slot.read().is_some();
            match cfg.mode {
                RecordingMode::Camera if !have_camera => return Err(AppError::msg("select a camera to record in Camera mode")),
                RecordingMode::Screen | RecordingMode::Social if !have_screen => {
                    let err = self.sources.lock().screen_error.clone();
                    return Err(AppError::msg(err.unwrap_or_else(|| "select a screen, window or region to record".into())));
                }
                _ => {}
            }
            let id = format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), &uuid::Uuid::new_v4().simple().to_string()[..6]);
            let m = SessionManifest::new(id.clone(), cfg.mode, Canvas { width: cfg.width, height: cfg.height }, cfg.fps);
            let dir = storage::create_session(&m)?;
            r.session_id = Some(id);
            r.session_dir = Some(dir);
            r.recorded_secs = 0.0;
            r.segment_count = 0;
            self.begin_segment(&mut r, &info, &cfg)
        })();
        match result {
            Ok(()) => {
                self.set_state(&mut r, RecorderState::Recording);
                Ok(self.status_of(&r))
            }
            Err(e) => {
                if let Some(id) = r.session_id.take() {
                    let _ = storage::delete_session(&id);
                }
                r.session_dir = None;
                self.fail(&mut r, &e);
                Err(e)
            }
        }
    }

    pub fn pause(&self) -> AppResult<RecorderStatus> {
        let mut r = self.rec.lock();
        if r.state != RecorderState::Recording {
            return Err(AppError::InvalidState(format!("cannot pause while {:?}", r.state)));
        }
        self.set_state(&mut r, RecorderState::Pausing);
        self.end_segment(&mut r);
        self.set_state(&mut r, RecorderState::Paused);
        Ok(self.status_of(&r))
    }

    pub fn resume(&self) -> AppResult<RecorderStatus> {
        let mut r = self.rec.lock();
        if r.state != RecorderState::Paused {
            return Err(AppError::InvalidState(format!("cannot resume while {:?}", r.state)));
        }
        let info = self.ffmpeg().ok_or(AppError::FfmpegMissing)?;
        self.set_state(&mut r, RecorderState::Resuming);
        let cfg = self.shared.config.read().clone();
        let have = (self.shared.screen_slot.read().is_some(), self.shared.camera_slot.read().is_some());
        let missing = match cfg.mode {
            RecordingMode::Camera if !have.1 => Some("select a camera to record in Camera mode".to_string()),
            RecordingMode::Screen | RecordingMode::Social if !have.0 => {
                Some(self.sources.lock().screen_error.clone().unwrap_or_else(|| "select a screen, window or region to record".into()))
            }
            _ => None,
        };
        let result = match missing {
            Some(m) => Err(AppError::msg(m)),
            None => self.begin_segment(&mut r, &info, &cfg),
        };
        match result {
            Ok(()) => {
                self.set_state(&mut r, RecorderState::Recording);
                Ok(self.status_of(&r))
            }
            Err(e) => {
                // Stay paused so completed checkpoints remain usable.
                r.error = Some(e.to_string());
                r.state = RecorderState::Paused;
                emit(&self.app, "recorder://state", self.status_of(&r));
                Err(e)
            }
        }
    }

    pub fn stop(&self) -> AppResult<RecorderStatus> {
        let session = {
            let mut r = self.rec.lock();
            if !matches!(r.state, RecorderState::Recording | RecorderState::Paused) {
                return Err(AppError::InvalidState(format!("cannot stop while {:?}", r.state)));
            }
            self.set_state(&mut r, RecorderState::Stopping);
            if self.shared.active.lock().is_some() {
                self.end_segment(&mut r);
            }
            self.set_state(&mut r, RecorderState::Processing);
            r.session_id.clone()
        };
        // Wait for all checkpoints to finish muxing.
        {
            let (lock, cv) = &*self.pending;
            let mut n = lock.lock();
            while *n > 0 {
                cv.wait_for(&mut n, Duration::from_millis(250));
            }
        }
        let mut r = self.rec.lock();
        self.set_state(&mut r, RecorderState::Completed);
        if let Some(id) = &session {
            emit(&self.app, "recorder://completed", id.clone());
        }
        Ok(self.status_of(&r))
    }

    /// Called by the supervisor when capture or encoding fails mid-segment: finalize what
    /// was recorded and fall back to Paused so earlier checkpoints are never lost.
    fn handle_failure(&self, msg: String) {
        let mut r = self.rec.lock();
        log::error!("recording failure: {msg}");
        if r.state == RecorderState::Recording {
            self.end_segment(&mut r);
            r.state = RecorderState::Paused;
        }
        r.error = Some(msg);
        emit(&self.app, "recorder://state", self.status_of(&r));
    }

    fn begin_segment(&self, r: &mut RecCtl, info: &FfmpegInfo, cfg: &StudioConfig) -> AppResult<()> {
        let session_id = r.session_id.clone().ok_or_else(|| AppError::InvalidState("no session".into()))?;
        let dir = r.session_dir.clone().ok_or_else(|| AppError::InvalidState("no session".into()))?;
        let seg_id = uuid::Uuid::new_v4().simple().to_string()[..10].to_string();
        let (number, _) = storage::update_manifest(&session_id, |m| Ok(m.next_number())).map(|(n, m)| (n, m))?;
        let stem = format!("seg-{number:03}");
        let raw_video = dir.join("raw").join(format!("{stem}.video.mp4"));
        let encoder = SegmentEncoder::start(info, info.live_encoder(), cfg.width, cfg.height, cfg.fps, &raw_video)?;

        // Arm audio sinks immediately before t0 so audio and video share a start time.
        let mut raw_audio = Vec::new();
        if let Some(mic) = self.shared.mic.read().clone() {
            let p = dir.join("raw").join(format!("{stem}.mic.wav"));
            let (sr, ch) = (mic.sample_rate.load(Ordering::Relaxed), mic.channels.load(Ordering::Relaxed) as u16);
            match mic.sink.start(&p, sr, ch) {
                Ok(()) => raw_audio.push(p),
                Err(e) => log::warn!("mic sink: {e}"),
            }
        }
        if let Some(sys) = self.shared.system.read().clone() {
            let p = dir.join("raw").join(format!("{stem}.system.wav"));
            let (sr, ch) = (sys.sample_rate.load(Ordering::Relaxed), sys.channels.load(Ordering::Relaxed) as u16);
            match sys.sink.start(&p, sr, ch) {
                Ok(()) => raw_audio.push(p),
                Err(e) => log::warn!("system audio sink: {e}"),
            }
        }

        // Source tracks for re-layout after recording (best effort: never blocks recording).
        let tracks = if cfg.editable_tracks {
            let screen = if cfg.wants_screen() {
                self.shared.screen_slot.read().as_ref().and_then(|s| s.latest()).map(|f| screen_track_size(f.width, f.height, cfg.fps, cfg.mode))
            } else {
                None
            };
            let camera = self.shared.camera_slot.read().as_ref().and_then(|s| s.latest()).map(|f| camera_track_size(f.width, f.height));
            let spec = TrackSpec { info, encoder: info.live_encoder(), dir: &dir, stem: &stem, mode: cfg.mode, fps: cfg.fps, screen, camera };
            match TrackWriter::start(spec) {
                Ok(t) => Some(t),
                Err(e) => {
                    log::warn!("source tracks disabled for this checkpoint: {e}");
                    None
                }
            }
        } else {
            None
        };

        let rel = |p: &Path| p.strip_prefix(&dir).unwrap_or(p).to_string_lossy().into_owned();
        let layout = self.layout();
        let seg = Segment {
            id: seg_id.clone(),
            number,
            file: format!("{stem}.mp4"),
            thumbnail: None,
            raw_video: rel(&raw_video),
            raw_audio: raw_audio.iter().map(|p| rel(p)).collect(),
            duration: 0.0,
            frames: 0,
            trim_start: 0.0,
            trim_end: 0.0,
            status: SegmentStatus::Recording,
            error: None,
            created_at: chrono::Utc::now(),
            layout_events: vec![],
            tracks: None,
            original_file: None,
            original_layout_events: None,
            audio_delay_ms: cfg.audio_delay_ms,
            canvas: None,
            mode: None,
        };
        let (_, manifest) = storage::update_manifest(&session_id, |m| {
            let mut seg = seg;
            let canvas = Canvas { width: cfg.width, height: cfg.height };
            if canvas != m.canvas || cfg.mode != m.mode {
                seg.canvas = Some(canvas);
                seg.mode = Some(cfg.mode);
            }
            m.segments.push(seg);
            Ok(())
        })?;
        r.segment_count = manifest.segments.len();

        *self.shared.active.lock() = Some(ActiveSegment {
            id: seg_id,
            number,
            t0: Instant::now(),
            fps: cfg.fps,
            width: cfg.width,
            height: cfg.height,
            frames: 0,
            duplicated: 0,
            encoder: Some(encoder),
            raw_video,
            raw_audio,
            thumb: dir.join(format!("{stem}.jpg")),
            thumb_done: false,
            layout_events: vec![LayoutEvent { t: 0.0, layout }],
            failed: false,
            tracks,
            audio_delay_ms: cfg.audio_delay_ms,
        });
        emit(&self.app, "session://updated", manifest);
        Ok(())
    }

    fn end_segment(&self, r: &mut RecCtl) {
        let Some(mut active) = self.shared.active.lock().take() else { return };
        if let Some(m) = self.shared.mic.read().as_ref() {
            m.sink.stop();
        }
        if let Some(s) = self.shared.system.read().as_ref() {
            s.sink.stop();
        }
        let duration = active.frames as f64 / active.fps as f64;
        r.recorded_secs += duration;
        log::info!(
            "segment {} ended: {} frames ({} duplicated), {:.2}s",
            active.number,
            active.frames,
            active.duplicated,
            duration
        );
        let session_id = r.session_id.clone().unwrap_or_default();
        let dir = r.session_dir.clone().unwrap_or_default();
        let info = self.ffmpeg();
        let app = self.app.clone();
        let pending = self.pending.clone();
        *pending.0.lock() += 1;

        let encoder = active.encoder.take();
        let tracks = active.tracks.take();
        let _ = storage::update_manifest(&session_id, |m| {
            let s = m.segment_mut(&active.id)?;
            s.status = SegmentStatus::Processing;
            s.frames = active.frames;
            s.duration = duration;
            s.layout_events = std::mem::take(&mut active.layout_events);
            Ok(())
        })
        .map(|(_, m)| emit(&app, "session://updated", m));

        std::thread::Builder::new()
            .name("finalize".into())
            .spawn(move || {
                let res = match info {
                    Some(info) => finalize_segment(&info, &dir, &active, encoder, tracks, duration),
                    None => Err(AppError::FfmpegMissing),
                };
                let update = storage::update_manifest(&session_id, |m| {
                    let s = m.segment_mut(&active.id)?;
                    match &res {
                        Ok((dur, thumb, tracks)) => {
                            s.tracks = tracks.clone();
                            s.status = SegmentStatus::Ready;
                            s.duration = *dur;
                            s.trim_start = 0.0;
                            s.trim_end = *dur;
                            s.thumbnail = thumb.clone();
                            s.error = None;
                        }
                        Err(e) => {
                            s.status = SegmentStatus::Failed;
                            s.error = Some(e.to_string());
                        }
                    }
                    Ok(())
                });
                match update {
                    Ok((_, m)) => emit(&app, "session://updated", m),
                    Err(e) => log::error!("manifest update failed: {e}"),
                }
                let (lock, cv) = &*pending;
                *lock.lock() -= 1;
                cv.notify_all();
            })
            .expect("finalize thread");
    }
}

fn sources_status(src: &Sources) -> SourcesStatus {
    let cam_status = src.camera.as_ref().map(|c| c.status());
    SourcesStatus {
        screen: SourceState {
            active: src.screen.is_some(),
            status: None,
            error: src.screen.as_ref().and_then(|s| s.failed()).or_else(|| src.screen_error.clone()),
            name: None,
        },
        camera: SourceState {
            active: cam_status == Some(DeviceStatus::Active),
            status: cam_status.map(|s| format!("{s:?}").to_lowercase()),
            error: src.camera.as_ref().and_then(|c| c.error()).or_else(|| src.camera_error.clone()),
            name: src.camera.as_ref().map(|c| c.id.clone()),
        },
        microphone: SourceState {
            active: src.mic.as_ref().map(|m| !m.shared.failed.load(Ordering::Relaxed)).unwrap_or(false),
            status: None,
            error: src.mic.as_ref().and_then(|m| m.shared.error.lock().clone()).or_else(|| src.mic_error.clone()),
            name: src.mic.as_ref().map(|m| m.device_name.clone()),
        },
        system_audio: SourceState { active: src.system.is_some(), status: None, error: src.system_error.clone(), name: None },
    }
}

/// Flush the encoder, mux audio, produce the thumbnail and delete intermediates.
#[allow(clippy::type_complexity)]
fn finalize_segment(
    info: &FfmpegInfo,
    dir: &Path,
    a: &ActiveSegment,
    encoder: Option<SegmentEncoder>,
    tracks: Option<TrackWriter>,
    duration: f64,
) -> AppResult<(f64, Option<String>, Option<String>)> {
    let enc_result = encoder.map(|e| e.finish()).unwrap_or(Ok(0));
    let stem = format!("seg-{:03}", a.number);
    let tracks_rel = match tracks.map(|t| t.finish()) {
        Some(Ok(meta)) if meta.frames == a.frames => Some(format!("tracks/{stem}.json")),
        other => {
            if let Some(r) = other {
                log::warn!("source tracks unusable: {:?}", r.map(|m| m.frames));
            }
            for p in track_files(dir, &stem) {
                let _ = std::fs::remove_file(p);
            }
            None
        }
    };
    let mut duration = duration;
    if let Err(e) = &enc_result {
        // A crashed encoder still leaves a readable fragmented MP4 up to its last fragment.
        log::warn!("encoder error, salvaging: {e}");
        duration = encoder::probe_duration(info, &a.raw_video).map_err(|_| AppError::msg(format!("{e}")))?;
    }
    if duration < 0.05 {
        return Err(AppError::msg("segment too short"));
    }
    let out = dir.join(format!("{stem}.mp4"));
    encoder::mux_segment(info, &a.raw_video, &a.raw_audio, duration, a.audio_delay_ms, &out)?;
    let thumb_name = format!("{stem}.jpg");
    if !a.thumb.exists() {
        let _ = encoder::thumbnail(info, &out, (duration / 2.0).min(0.5), &dir.join(&thumb_name));
    }
    let thumb = dir.join(&thumb_name).exists().then_some(thumb_name);
    // Intermediates are no longer needed once the checkpoint file is complete.
    let _ = std::fs::remove_file(&a.raw_video);
    for p in &a.raw_audio {
        let _ = std::fs::remove_file(p);
    }
    Ok((duration, thumb, tracks_rel))
}

/// Finalize segments that were still recording/processing when the app last exited.
fn recover_sessions(info: &FfmpegInfo) {
    for m in storage::list_sessions() {
        let dir = storage::session_dir(&m.id);
        for seg in m.segments.iter().filter(|s| matches!(s.status, SegmentStatus::Recording | SegmentStatus::Processing)) {
            let raw = dir.join(&seg.raw_video);
            let audio: Vec<PathBuf> = seg.raw_audio.iter().map(|p| dir.join(p)).filter(|p| p.exists()).collect();
            let out = dir.join(&seg.file);
            let res = (|| -> AppResult<f64> {
                if !raw.exists() {
                    return Err(AppError::msg("raw capture missing"));
                }
                let d = encoder::probe_duration(info, &raw)?;
                encoder::mux_segment(info, &raw, &audio, d, seg.audio_delay_ms, &out)?;
                Ok(d)
            })();
            let thumb_name = seg.file.replace(".mp4", ".jpg");
            if res.is_ok() && !dir.join(&thumb_name).exists() {
                let _ = encoder::thumbnail(info, &out, 0.3, &dir.join(&thumb_name));
            }
            let _ = storage::update_manifest(&m.id, |mm| {
                let s = mm.segment_mut(&seg.id)?;
                match &res {
                    Ok(d) => {
                        s.status = SegmentStatus::Ready;
                        s.duration = *d;
                        s.trim_start = 0.0;
                        s.trim_end = *d;
                        s.thumbnail = dir.join(&thumb_name).exists().then(|| thumb_name.clone());
                        s.error = Some("Recovered after an unexpected exit".into());
                    }
                    Err(e) => {
                        s.status = SegmentStatus::Failed;
                        s.error = Some(format!("Could not recover: {e}"));
                    }
                }
                Ok(())
            });
            log::info!("recovered segment {} of {}: {:?}", seg.number, m.id, res.as_ref().map(|_| "ok"));
        }
    }
}

// -------------------------------------------------------------------- threads

fn supervisor_loop(engine: std::sync::Weak<Engine>, rx: Receiver<Control>) {
    let mut last_status: Option<String> = None;
    loop {
        let msg = rx.recv_timeout(Duration::from_millis(500));
        let Some(e) = engine.upgrade() else { return };
        match msg {
            Ok(Control::Failure(m)) => e.handle_failure(m),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            Err(_) => {}
        }
        // Device health: report changes and stop recording if the screen source died.
        let status = e.sources_status();
        let key = serde_json::to_string(&status).unwrap_or_default();
        if last_status.as_deref() != Some(&key) {
            emit(&e.app, "studio://sources", status.clone());
            last_status = Some(key);
        }
        let screen_failed = e.sources.lock().screen.as_ref().and_then(|s| s.failed());
        if let Some(msg) = screen_failed {
            if e.state() == RecorderState::Recording {
                e.handle_failure(msg);
            }
        }
    }
}

enum PreviewJob {
    Canvas { buf: FrameBuf, w: u32, h: u32 },
    Thumbnail { buf: FrameBuf, w: u32, h: u32, path: PathBuf },
    ScreenThumb { frame: Arc<Frame> },
}

/// Longest side the screen is captured at. macOS scales on the GPU, so capturing a Retina
/// display at the size the canvas shows it (instead of 3024×1964 and shrinking every frame on
/// the CPU) saves most of the per-frame work. Social mode zooms into the screen and keeps
/// full detail.
fn screen_capture_edge(cfg: &StudioConfig) -> u32 {
    match cfg.mode {
        RecordingMode::Social => 3840,
        _ => cfg.width.max(cfg.height).clamp(1280, 3200),
    }
}

/// Per-recording compositor timing, for spotting what makes a recording stutter.
#[derive(Default)]
struct LoopStats {
    frames: u64,
    render_sum: f64,
    render_max: f64,
    wait_sum: f64,
    wait_max: f64,
    /// Loop iterations that took longer than a 30 fps frame (each one repeats a frame).
    late: u64,
    gap_max: f64,
}

impl LoopStats {
    fn frame(&mut self, render_ms: f64, gap_ms: f64) {
        self.frames += 1;
        self.render_sum += render_ms;
        self.render_max = self.render_max.max(render_ms);
        if gap_ms > 40.0 {
            self.late += 1;
        }
        self.gap_max = self.gap_max.max(gap_ms);
    }
    fn encoder_wait(&mut self, ms: f64) {
        self.wait_sum += ms;
        self.wait_max = self.wait_max.max(ms);
    }
    fn log(&self) {
        let n = self.frames.max(1) as f64;
        log::info!(
            "compositor: {} frames, render avg {:.1} / max {:.1} ms, encoder wait avg {:.1} / max {:.1} ms, {} late loops (longest gap {:.0} ms)",
            self.frames,
            self.render_sum / n,
            self.render_max,
            self.wait_sum / n,
            self.wait_max,
            self.late,
            self.gap_max
        );
    }
}

fn preview_size(w: u32, h: u32, max_long: u32) -> (u32, u32) {
    let s = (max_long as f64 / w.max(h) as f64).min(1.0);
    (((w as f64 * s).round() as u32 & !1).max(2), ((h as f64 * s).round() as u32 & !1).max(2))
}

pub fn encode_jpeg(bgra: &[u8], w: u32, h: u32, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((w * h / 4) as usize);
    let enc = jpeg_encoder::Encoder::new(&mut out, quality);
    enc.encode(bgra, w as u16, h as u16, jpeg_encoder::ColorType::Bgra).ok()?;
    Some(out)
}

fn preview_loop(shared: Arc<Shared>, rx: Receiver<PreviewJob>) {
    let mut renderer = Renderer::new(true);
    for job in rx.iter() {
        match job {
            PreviewJob::Canvas { buf, w, h } => {
                let (pw, ph) = preview_size(w, h, 1280);
                let small = if (pw, ph) != (w, h) { renderer.downscale(&buf, w, h, pw, ph) } else { Some(buf.to_vec()) };
                let Some(small) = small else { continue };
                if let Some(jpg) = encode_jpeg(&small, pw, ph, 78) {
                    let mut msg = Vec::with_capacity(jpg.len() + 1);
                    msg.push(PREVIEW_FRAME);
                    msg.extend_from_slice(&jpg);
                    let ch = shared.preview.lock().clone();
                    if let Some(ch) = ch {
                        if ch.send(InvokeResponseBody::Raw(msg)).is_err() {
                            *shared.preview.lock() = None;
                        }
                    }
                }
            }
            PreviewJob::Thumbnail { buf, w, h, path } => {
                let (tw, th) = preview_size(w, h, 480);
                if let Some(small) = renderer.downscale(&buf, w, h, tw, th) {
                    if let Some(jpg) = encode_jpeg(&small, tw, th, 82) {
                        let _ = std::fs::write(path, jpg);
                    }
                }
            }
            PreviewJob::ScreenThumb { frame } => {
                let (tw, th) = preview_size(frame.width, frame.height, 360);
                if let Some(small) = renderer.downscale(&frame.data, frame.width, frame.height, tw, th) {
                    if let Some(jpg) = encode_jpeg(&small, tw, th, 70) {
                        let mut msg = Vec::with_capacity(jpg.len() + 1);
                        msg.push(PREVIEW_SCREEN_THUMB);
                        msg.extend_from_slice(&jpg);
                        let ch = shared.preview.lock().clone();
                        if let Some(ch) = ch {
                            let _ = ch.send(InvokeResponseBody::Raw(msg));
                        }
                    }
                }
            }
        }
    }
}

fn compositor_loop(shared: Arc<Shared>, app: AppHandle, control: Sender<Control>) {
    crate::platform::set_thread_role(crate::platform::ThreadRole::Realtime);
    let mut renderer = Renderer::new(true);
    let mut anim = SceneAnimator::default();
    let mut tracker = SmartViewport::default();
    let mut seen_layout = 0u64;
    let mut seen_avail = (false, false, 0u32, 0u32);
    let (pv_tx, pv_rx) = bounded::<PreviewJob>(2);
    {
        let s = shared.clone();
        std::thread::Builder::new().name("preview".into()).spawn(move || preview_loop(s, pv_rx)).expect("preview thread");
    }
    let mut pool: Vec<Vec<u8>> = Vec::new();
    let mut inflight: VecDeque<FrameBuf> = VecDeque::new();
    let mut last_tick = Instant::now();
    let mut last_preview = Instant::now() - Duration::from_secs(1);
    let mut last_meter = Instant::now();
    let mut last_viewport = Instant::now();
    let mut last_screen_thumb = Instant::now() - Duration::from_secs(10);
    let mut render_count = 0u32;
    let mut render_window = Instant::now();
    let mut render_fps = 0f32;
    let mut dropped = 0u64;
    let mut last_mode = RecordingMode::Screen;
    // Timing of the frames of the current recording, logged when it pauses or stops.
    let mut stats = LoopStats::default();

    while !shared.quit.load(Ordering::Relaxed) {
        let cfg = shared.config.read().clone();
        let recording = shared.active.lock().as_ref().map(|a| (a.t0, a.frames, a.fps, a.width, a.height));
        let has_preview = shared.preview.lock().is_some();
        let now = Instant::now();

        if now.duration_since(last_meter) >= Duration::from_millis(66) {
            last_meter = now;
            let mic = shared.mic.read().as_ref().map(|m| m.take_peak()).unwrap_or(0.0);
            let sys = shared.system.read().as_ref().map(|m| m.take_peak()).unwrap_or(0.0);
            if now.duration_since(render_window) >= Duration::from_secs(1) {
                render_fps = render_count as f32 / now.duration_since(render_window).as_secs_f32();
                render_count = 0;
                render_window = now;
            }
            emit(&app, "studio://meters", Meters { microphone: mic, system_audio: sys, render_fps, dropped_frames: dropped });
        }

        if recording.is_none() && stats.frames > 0 {
            stats.log();
            stats = LoopStats::default();
        }
        if recording.is_none() && !has_preview {
            std::thread::sleep(Duration::from_millis(40));
            last_tick = Instant::now();
            continue;
        }

        if cfg.mode != last_mode {
            tracker.reset();
            last_mode = cfg.mode;
        }

        let dt = now.duration_since(last_tick).as_secs_f64();
        last_tick = now;

        let screen = if cfg.mode == RecordingMode::Camera { None } else { shared.screen_slot.read().as_ref().and_then(|s| s.latest()) };
        let camera = shared.camera_slot.read().as_ref().and_then(|s| s.latest());

        let (out_w, out_h) = (cfg.width, cfg.height);
        let (cw, ch) = match recording {
            Some((_, _, _, w, h)) => (w, h),
            None => preview_size(out_w, out_h, 1280),
        };

        let (layout, version, animate) = {
            let l = shared.layout.lock();
            (l.layout.clone(), l.version, l.animate)
        };
        let avail = (screen.is_some(), camera.is_some(), out_w, out_h);
        if version != seen_layout || avail != seen_avail {
            let structural = avail.2 != seen_avail.2 || avail.3 != seen_avail.3;
            anim.retarget(compute_scene(&layout, out_w, out_h, avail.0, avail.1), (animate || avail != seen_avail) && !structural, now);
            seen_layout = version;
            seen_avail = avail;
        }
        let scene = anim.current(now);

        let mut screen_input = None;
        let mut screen_crop = (0.0, 0.0, 0.0, 0.0);
        if let Some(f) = screen.as_ref() {
            if cfg.mode == RecordingMode::Social {
                let r = scene.screen.rect;
                let aspect = ((r.w * out_w as f32) / (r.h * out_h as f32).max(1.0)).max(0.05) as f64;
                let cursor = crate::platform::cursor_position().and_then(|(x, y)| f.geometry.and_then(|g| g.to_pixels(x, y, f.width, f.height)));
                let tracking = shared.tracking.read().clone();
                let vp = tracker.update(dt, cursor, crate::platform::left_button_down(), f.width as f64, f.height as f64, aspect, &tracking);
                if now.duration_since(last_viewport) >= Duration::from_millis(66) {
                    last_viewport = now;
                    emit(
                        &app,
                        "studio://viewport",
                        ViewportInfo {
                            source_width: f.width,
                            source_height: f.height,
                            x: vp.x,
                            y: vp.y,
                            w: vp.w,
                            h: vp.h,
                            cursor,
                            follow: tracking.follow,
                        },
                    );
                }
                screen_input = Some(ScreenInput { frame: f, crop: (vp.x, vp.y, vp.w, vp.h), fit: ScreenFit::Fill });
            } else {
                screen_input = Some(ScreenInput { frame: f, crop: (0.0, 0.0, f.width as f64, f.height as f64), fit: ScreenFit::Contain });
            }
            screen_crop = screen_input.as_ref().map(|s| s.crop).unwrap_or_default();
            if has_preview && now.duration_since(last_screen_thumb) >= Duration::from_millis(1000) {
                last_screen_thumb = now;
                let _ = pv_tx.try_send(PreviewJob::ScreenThumb { frame: f.clone() });
            }
        }
        let effect = layout.camera.background;
        // Processed camera frames (face transformation and/or background effect) are used
        // while fresh; otherwise the raw camera shows, except with the privacy shield on: then
        // the camera is only ever shown transformed (a stale avatar frame, or nothing), and
        // only frames made after the shield was switched on count.
        let face = shared.face.settings();
        let face_on = face.active() && camera.is_some();
        let shield = face_on && face.shielded();
        let shield_since = shared.face.shield_since();
        // Processed frames stay in use through short hiccups (a busy CPU can delay person
        // segmentation): falling back to the raw camera for a moment would flash the real
        // background in and out of the recording.
        let usable = |f: &Arc<Frame>| if shield { f.captured_at > shield_since } else { f.captured_at.elapsed() < Duration::from_millis(1500) };
        let fx_camera = if (effect != CameraBackground::None || face_on) && camera.is_some() { shared.camera_fx_slot.latest().filter(usable) } else { None };
        let shown_camera = if shield { fx_camera.clone() } else { fx_camera.clone().or_else(|| camera.clone()) };
        // The source tracks get the transformed camera too, so a re-rendered layout never
        // reveals a face an avatar was hiding.
        let track_camera = if face_on {
            let f = shared.face_slot.latest().filter(usable);
            if shield {
                f
            } else {
                f.or_else(|| camera.clone())
            }
        } else {
            camera.clone()
        };
        let camera_input = shown_camera.as_ref().map(|f| CameraInput {
            frame: f,
            mirror: layout.camera.mirror,
            border_color: parse_hex_bgra(&layout.camera.border_color),
            alpha: fx_camera.is_some() && effect == CameraBackground::Remove,
        });

        // Recycle buffers the encoder / preview have released.
        while let Some(front) = inflight.front() {
            if Arc::strong_count(front) == 1 {
                if let Ok(v) = Arc::try_unwrap(inflight.pop_front().unwrap()) {
                    if pool.len() < 4 {
                        pool.push(v);
                    }
                }
            } else {
                break;
            }
        }
        while inflight.len() > 24 {
            inflight.pop_front();
        }
        // Laser pointer: stamps relative to the screen crop (stored with the source tracks too).
        let screen_fit = screen_input.as_ref().map(|s| s.fit);
        // The laser thread tracks the mouse and shows the laser on screen; it maps into this
        // capture. When the on-screen overlay is itself captured (this app not hidden), the
        // screen frames already contain the laser, so it is not drawn twice.
        let laser_dots = match (screen.as_ref(), cfg.laser_pointer) {
            (Some(f), true) => {
                let laser = &*crate::laser_overlay::SHARED;
                if let Some(g) = f.geometry {
                    laser.publish_target(g, f.width, f.height);
                }
                let overlay_captured = laser.overlay_visible() && !(cfg.hide_self && cfg!(not(target_os = "linux")));
                if overlay_captured {
                    Vec::new()
                } else {
                    laser.dots_for_crop(f.width, f.height, screen_crop)
                }
            }
            _ => Vec::new(),
        };
        let need = (cw * ch * 4) as usize;
        let mut buf = pool.pop().filter(|b| b.len() == need).unwrap_or_else(|| vec![0u8; need]);
        let bg_image = layout.background_image.as_deref().and_then(crate::backgrounds::load);
        let bg_color = parse_hex_bgra(&layout.background);
        let background = bg_image.as_deref().map_or(Background::Color(bg_color), |i| Background::Image(i, bg_color));
        let render_t0 = Instant::now();
        renderer.render(&mut buf, cw, ch, background, &scene, screen_input, camera_input);
        let render_ms = render_t0.elapsed().as_secs_f64() * 1000.0;
        if let Some(fit) = screen_fit {
            crate::compositor::draw_laser(&mut buf, cw, ch, &scene, screen_crop, fit, &laser_dots);
        }
        render_count += 1;
        let buf: FrameBuf = Arc::new(buf);

        let mut next_deadline = now + Duration::from_millis(33);
        if recording.is_some() {
            let mut guard = shared.active.lock();
            if let Some(a) = guard.as_mut() {
                let due = (now.duration_since(a.t0).as_secs_f64() * a.fps as f64).floor() as u64 + 1;
                let before = a.frames;
                let mut first = true;
                while a.frames < due && !a.failed {
                    let send_t0 = Instant::now();
                    let ok = a.encoder.as_ref().map(|e| e.send(buf.clone())).unwrap_or(false);
                    stats.encoder_wait(send_t0.elapsed().as_secs_f64() * 1000.0);
                    if !ok {
                        a.failed = true;
                        let _ = control.send(Control::Failure("The video encoder stopped unexpectedly. The recording was paused and saved.".into()));
                        break;
                    }
                    if !first {
                        a.duplicated += 1;
                        dropped += 1;
                    }
                    first = false;
                    a.frames += 1;
                }
                let sent = (a.frames - before) as u32;
                if sent > 0 {
                    if let Some(t) = a.tracks.as_ref() {
                        if !t.push(screen.clone(), screen_crop, track_camera.clone(), laser_dots.iter().map(|d| d.to_array()).collect(), sent) {
                            log::warn!("source track writer stopped; this checkpoint keeps its composite only");
                            a.tracks = None;
                        }
                    }
                }
                if !a.thumb_done && a.frames >= (a.fps / 2) as u64 {
                    a.thumb_done = true;
                    let _ = pv_tx.try_send(PreviewJob::Thumbnail { buf: buf.clone(), w: cw, h: ch, path: a.thumb.clone() });
                }
                next_deadline = a.t0 + Duration::from_secs_f64(a.frames as f64 / a.fps as f64);
            }
        }

        if recording.is_some() {
            stats.frame(render_ms, dt * 1000.0);
        }
        // The preview is only a monitor while recording: 20 fps leaves the CPU to the video.
        let preview_every = if recording.is_some() { 50 } else { 32 };
        if has_preview && now.duration_since(last_preview) >= Duration::from_millis(preview_every) {
            last_preview = now;
            if pv_tx.try_send(PreviewJob::Canvas { buf: buf.clone(), w: cw, h: ch }).is_err() {
                // Preview is busy; skip this frame (recording is unaffected).
            }
        }
        inflight.push_back(buf);

        let now2 = Instant::now();
        if next_deadline > now2 {
            std::thread::sleep(next_deadline - now2);
        }
    }
}

/// Transforms the camera off the compositor thread (face tracking and avatars, face
/// effects, then the background effect), so processing latency never stalls recording: the
/// compositor uses the newest processed frame and falls back to the raw camera when it lags.
fn camera_fx_loop(shared: Arc<Shared>) {
    crate::platform::set_thread_role(crate::platform::ThreadRole::Capture);
    let mut fx = FxProcessor::new();
    let mut face = FacePipeline::new(shared.face.clone());
    let mut face_was_on = false;
    let mut last_seq = u64::MAX;
    let mut last_slot = 0usize;
    let mut logged = false;
    let mut skipped: Option<(CameraBackground, &str)> = None;
    while !shared.quit.load(Ordering::Relaxed) {
        let (effect, image_id, mirror) = {
            let l = shared.layout.lock();
            let c = &l.layout.camera;
            fx.set_blur(c.background_blur, c.background_image_blur);
            (c.background, c.background_image.clone(), c.mirror)
        };
        let image = image_id.as_deref().filter(|_| effect == CameraBackground::Image).and_then(crate::backgrounds::load);
        let settings = shared.face.settings();
        let face_on = settings.active();
        let slot = shared.camera_slot.read().clone();
        let wanted = shared.preview.lock().is_some() || shared.active.lock().is_some();
        let Some(slot) = slot.filter(|_| (effect != CameraBackground::None || face_on) && wanted) else {
            shared.camera_fx_slot.clear();
            shared.face_slot.clear();
            if face_was_on {
                face.reset();
                face_was_on = false;
            }
            last_seq = u64::MAX;
            std::thread::sleep(Duration::from_millis(60));
            continue;
        };
        // A different camera (or the face pipeline switching off): start tracking afresh.
        let slot_id = Arc::as_ptr(&slot) as usize;
        if slot_id != last_slot || (face_was_on && !face_on) {
            last_slot = slot_id;
            face.reset();
            shared.face_slot.clear();
        }
        face_was_on = face_on;
        let seq = slot.seq();
        if seq == last_seq {
            std::thread::sleep(Duration::from_millis(4));
            continue;
        }
        last_seq = seq;
        let Some(f) = slot.latest() else { continue };
        // Read the settings again now that the frame is taken: a frame captured after the
        // privacy shield came on is always processed with it.
        let settings = shared.face.settings();
        let face_on = settings.active();
        let t = Instant::now();
        // A whole character on its own backdrop is its own foreground mask; otherwise person
        // segmentation runs alongside face processing.
        let avatar_alone = settings.mode.is_avatar() && settings.placement == AvatarPlacement::Character;
        let segment = effect != CameraBackground::None && !(face_on && avatar_alone) && crate::camera_fx::supported();
        let (out, person) = if !face_on {
            (FaceOutput::Passthrough, None)
        } else if segment {
            std::thread::scope(|sc| {
                let job = sc.spawn(|| fx.person_mask(&f));
                let out = face.process(&f, &settings, mirror);
                (out, job.join().ok().flatten())
            })
        } else {
            (face.process(&f, &settings, mirror), None)
        };
        let (base, coverage, complete) = match out {
            FaceOutput::Passthrough => (f.clone(), None, false),
            FaceOutput::Processed { frame, coverage, complete } => (frame, coverage, complete),
        };
        if face_on {
            shared.face_slot.publish_arc(base.clone());
        }
        let finished = if effect == CameraBackground::None {
            None
        } else {
            let mask = if complete {
                coverage
            } else {
                let person = person.or_else(|| if segment || !face_on { fx.person_mask(&f) } else { None });
                match (person, coverage) {
                    // An avatar head drawn over the camera may reach past the person mask.
                    (Some(mut p), Some(c)) => {
                        for (a, b) in p.iter_mut().zip(c) {
                            *a = (*a).max(b);
                        }
                        Some(p)
                    }
                    (p, _) => p,
                }
            };
            let had_mask = mask.is_some();
            let out = mask.and_then(|m| fx.composite(&base, &m, effect, image.as_deref(), mirror));
            if out.is_none() {
                let why = if effect == CameraBackground::Image && image.is_none() {
                    "no picture"
                } else if !had_mask {
                    "no person mask"
                } else {
                    "composite failed"
                };
                if skipped != Some((effect, why)) {
                    log::warn!("camera fx: background {effect:?} not applied ({why}; picture {image_id:?})");
                    skipped = Some((effect, why));
                }
            } else {
                skipped = None;
            }
            out
        };
        if !logged && (face_on || finished.is_some()) {
            logged = true;
            log::info!("camera fx: face {:?} / background {:?}, {}x{} in {:.1} ms", settings.mode, effect, f.width, f.height, t.elapsed().as_secs_f64() * 1000.0);
        }
        match finished {
            Some(o) => shared.camera_fx_slot.publish(o),
            None if face_on => shared.camera_fx_slot.publish_arc(base),
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Capture one still of a display for the region picker (independent of the live source).
pub fn snapshot_display(display_id: u32) -> AppResult<String> {
    let frame = snapshot_frame(display_id, true)?;
    let jpg = encode_jpeg(&frame.data, frame.width, frame.height, 82).ok_or_else(|| AppError::msg("jpeg encode failed"))?;
    Ok(format!("data:image/jpeg;base64,{}", base64(&jpg)))
}

/// One frame of a display, optionally with this app's windows excluded.
pub fn snapshot_frame(display_id: u32, exclude_self: bool) -> AppResult<Arc<Frame>> {
    let cap = ScreenCapture::start(ScreenCaptureOptions {
        target: CaptureTarget::Display { display_id },
        fps: 10,
        show_cursor: false,
        exclude_self,
        max_long_edge: 1600,
    })?;
    let start = Instant::now();
    let frame = loop {
        if let Some(f) = cap.slot.latest() {
            break f;
        }
        if start.elapsed() > Duration::from_secs(3) {
            return Err(AppError::msg("no frame received from the display"));
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    drop(cap);
    Ok(frame)
}

pub fn base64(d: &[u8]) -> String {
    base64_lite::encode(d)
}

mod base64_lite {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pub fn encode(d: &[u8]) -> String {
        let mut o = String::with_capacity(d.len().div_ceil(3) * 4);
        for c in d.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            o.push(T[(n >> 18) as usize & 63] as char);
            o.push(T[(n >> 12) as usize & 63] as char);
            o.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            o.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        o
    }

    #[cfg(test)]
    #[test]
    fn b64() {
        assert_eq!(encode(b"hello"), "aGVsbG8=");
        assert_eq!(encode(b"ab"), "YWI=");
    }
}
