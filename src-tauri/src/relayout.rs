//! Re-render a finished checkpoint with a new layout from its source tracks (`tracks.rs`).
//!
//! The screen and camera tracks are decoded frame by frame, composited with the same
//! renderer used live, encoded, and muxed with the checkpoint's existing audio. The first
//! re-render keeps the live composite as `<stem>.original.mp4` so it can be restored.

use crate::camera_fx::FxProcessor;
use crate::compositor::{compute_scene, parse_hex_bgra, Background, CameraBackground, CameraInput, Layout, Renderer, SceneAnimator, ScreenFit, ScreenInput};
use crate::encoder::{self, FfmpegInfo, SegmentEncoder};
use crate::error::{AppError, AppResult};
use crate::frame::Frame;
use crate::segments::{LayoutEvent, RecordingMode, Segment, SegmentStatus, SessionManifest};
use crate::storage;
use crate::tracks::TrackMeta;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayoutProgress {
    pub session_id: String,
    pub segment_id: String,
    pub progress: f64,
    /// running | completed | error
    pub state: &'static str,
    pub error: Option<String>,
}

struct PreviewCache {
    key: (String, String, u64),
    meta: TrackMeta,
    screen: Option<Frame>,
    camera: Option<Frame>,
}

#[derive(Default)]
pub struct RelayoutManager {
    busy: Mutex<HashSet<(String, String)>>,
    cache: Mutex<Option<PreviewCache>>,
    fx: Mutex<Option<FxProcessor>>,
}

/// Reads raw BGRA frames from a track through an ffmpeg decoder.
struct TrackReader {
    child: Child,
    out: ChildStdout,
    frame: Frame,
}

impl TrackReader {
    fn open(info: &FfmpegInfo, path: &Path, w: u32, h: u32, start: Option<f64>, frames: Option<u64>) -> AppResult<Self> {
        let mut cmd = encoder::command(&info.ffmpeg);
        cmd.args(["-hide_banner", "-v", "error"]);
        if let Some(s) = start {
            cmd.args(["-ss", &format!("{s:.4}")]);
        }
        cmd.arg("-i").arg(path);
        if let Some(n) = frames {
            cmd.args(["-frames:v", &n.to_string()]);
        }
        cmd.args(["-vf", &format!("scale={w}:{h}"), "-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"]);
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let out = child.stdout.take().ok_or_else(|| AppError::msg("decoder stdout unavailable"))?;
        Ok(Self { child, out, frame: Frame::new(w, h, vec![0u8; (w * h * 4) as usize]) })
    }

    /// Advance to the next frame. On end of stream the previous frame is kept.
    fn next(&mut self) -> bool {
        self.out.read_exact(&mut self.frame.data).is_ok()
    }
}

impl Drop for TrackReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn screen_fit(mode: RecordingMode) -> ScreenFit {
    if mode == RecordingMode::Social {
        ScreenFit::Fill
    } else {
        ScreenFit::Contain
    }
}

fn load(session_id: &str, segment_id: &str) -> AppResult<(SessionManifest, Segment, PathBuf, TrackMeta)> {
    let m = storage::read_session(session_id)?;
    let seg = m.segment(segment_id)?.clone();
    if seg.status != SegmentStatus::Ready {
        return Err(AppError::InvalidState("this checkpoint is not ready".into()));
    }
    let rel = seg.tracks.clone().ok_or_else(|| AppError::msg("this checkpoint was recorded without source tracks, so its layout cannot be changed"))?;
    let dir = storage::session_dir(session_id);
    let meta = TrackMeta::load(&dir.join(rel))?;
    Ok((m, seg, dir, meta))
}

#[allow(clippy::too_many_arguments)]
fn draw(
    renderer: &mut Renderer,
    fx: &mut Option<FxProcessor>,
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    layout: &Layout,
    scene: &crate::compositor::layout::Scene,
    mode: RecordingMode,
    screen: Option<(&Frame, [f32; 4])>,
    camera: Option<&Frame>,
    laser: &[[f32; 4]],
    // Seconds into the checkpoint: which frame of an animated background shows.
    secs: f64,
) {
    let screen_input = screen.map(|(f, c)| ScreenInput { frame: f, crop: (c[0] as f64, c[1] as f64, c[2] as f64, c[3] as f64), fit: screen_fit(mode) });
    let effect = layout.camera.background;
    let processed = match (camera, effect) {
        (Some(f), e) if e != CameraBackground::None => {
            let image = layout.camera.background_image.as_deref().filter(|_| e == CameraBackground::Image).and_then(|id| crate::backgrounds::load_at(id, secs));
            let fx = fx.get_or_insert_with(FxProcessor::new);
            fx.set_blur(layout.camera.background_blur, layout.camera.background_image_blur);
            fx.apply(f, e, image.as_deref(), layout.camera.mirror)
        }
        _ => None,
    };
    let cam = processed.as_ref().or(camera);
    let camera_input = cam.map(|f| CameraInput {
        frame: f,
        mirror: layout.camera.mirror,
        border_color: parse_hex_bgra(&layout.camera.border_color),
        alpha: processed.is_some() && effect == CameraBackground::Remove,
    });
    let bg_image = layout.background_image.as_deref().and_then(|id| crate::backgrounds::load_at(id, secs));
    let bg_color = parse_hex_bgra(&layout.background);
    let background = bg_image.as_deref().map_or(Background::Color(bg_color), |i| Background::Image(i, bg_color));
    let placed = screen_input.as_ref().map(|s| (s.crop, s.fit));
    renderer.render(canvas, cw, ch, background, scene, screen_input, camera_input);
    if let Some((crop, fit)) = placed {
        let dots: Vec<_> = laser.iter().map(|a| crate::laser::LaserDot::from_array(*a)).collect();
        crate::compositor::draw_laser(canvas, cw, ch, scene, crop, fit, &dots);
    }
}

impl RelayoutManager {
    pub fn is_busy(&self, session_id: &str) -> bool {
        self.busy.lock().iter().any(|(s, _)| s == session_id)
    }

    /// Render one frame of the checkpoint at `t` seconds with `layout`, as a JPEG data URL.
    pub fn preview(&self, info: &FfmpegInfo, session_id: &str, segment_id: &str, layout: &Layout, t: f64) -> AppResult<String> {
        let mut cache = self.cache.lock();
        let (m, seg, dir, meta) = load(session_id, segment_id)?;
        let idx = ((t.max(0.0) * meta.fps as f64).round() as u64).min(meta.frames.saturating_sub(1));
        let key = (session_id.to_string(), segment_id.to_string(), idx);
        if cache.as_ref().map(|c| c.key != key).unwrap_or(true) {
            let at = idx as f64 / meta.fps as f64;
            let grab = |tf: &Option<crate::tracks::TrackFile>| -> Option<Frame> {
                let tf = tf.as_ref()?;
                let mut r = TrackReader::open(info, &dir.join(&tf.file), tf.width, tf.height, Some(at), Some(1)).ok()?;
                r.next().then(|| std::mem::replace(&mut r.frame, Frame::new(1, 1, vec![0; 4])))
            };
            let screen = grab(&meta.screen);
            let camera = grab(&meta.camera);
            *cache = Some(PreviewCache { key, meta, screen, camera });
        }
        let c = cache.as_ref().unwrap();
        let i = idx as usize;
        let crop = c.meta.crops.get(i).copied().flatten();
        let has_cam = c.meta.camera_present.get(i).copied().unwrap_or(0) == 1 && c.camera.is_some();
        let screen = match (&c.screen, crop) {
            (Some(f), Some(cr)) => Some((f, cr)),
            _ => None,
        };
        let cv = m.canvas_of(&seg);
        let (pw, ph) = crate::capture::cap_size(cv.width as f64, cv.height as f64, 960);
        let scene = compute_scene(layout, pw, ph, screen.is_some(), has_cam);
        let mut canvas = vec![0u8; (pw * ph * 4) as usize];
        let mut fx = self.fx.lock();
        let laser = c.meta.laser.get(i).map(Vec::as_slice).unwrap_or(&[]);
        draw(&mut Renderer::new(true), &mut fx, &mut canvas, pw, ph, layout, &scene, c.meta.mode, screen, if has_cam { c.camera.as_ref() } else { None }, laser, i as f64 / c.meta.fps.max(1) as f64);
        let jpg = crate::recorder::encode_jpeg(&canvas, pw, ph, 85).ok_or_else(|| AppError::msg("jpeg encode failed"))?;
        Ok(format!("data:image/jpeg;base64,{}", crate::recorder::base64(&jpg)))
    }

    /// Start re-rendering a checkpoint in the background. Progress: `relayout://progress`.
    pub fn start(self: &Arc<Self>, app: AppHandle, info: FfmpegInfo, session_id: String, segment_id: String, layout: Layout) -> AppResult<()> {
        let key = (session_id.clone(), segment_id.clone());
        let (_m, _seg, _dir, _meta) = load(&session_id, &segment_id)?;
        if !self.busy.lock().insert(key.clone()) {
            return Err(AppError::InvalidState("this checkpoint is already being re-rendered".into()));
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("relayout".into())
            .spawn(move || {
                let emit = |progress: f64, state: &'static str, error: Option<String>| {
                    let _ = app.emit(
                        "relayout://progress",
                        RelayoutProgress { session_id: session_id.clone(), segment_id: segment_id.clone(), progress, state, error },
                    );
                };
                emit(0.0, "running", None);
                let res = render_segment(&info, &session_id, &segment_id, &layout, &|p| emit(p, "running", None));
                me.busy.lock().remove(&key);
                match res {
                    Ok(m) => {
                        let _ = app.emit("session://updated", m);
                        emit(1.0, "completed", None);
                    }
                    Err(e) => {
                        log::error!("relayout failed: {e}");
                        emit(0.0, "error", Some(e.to_string()));
                    }
                }
            })
            .map_err(AppError::from)?;
        Ok(())
    }

    /// Restore the live-recorded composite of a re-rendered checkpoint.
    pub fn revert(&self, info: &FfmpegInfo, session_id: &str, segment_id: &str) -> AppResult<SessionManifest> {
        if self.busy.lock().iter().any(|(s, g)| s == session_id && g == segment_id) {
            return Err(AppError::InvalidState("wait for the re-render to finish".into()));
        }
        let info_dir = storage::session_dir(session_id);
        let (_, m) = storage::update_manifest(session_id, |m| {
            let s = m.segment_mut(segment_id)?;
            let orig = s.original_file.take().ok_or_else(|| AppError::msg("this checkpoint has not been re-rendered"))?;
            std::fs::rename(info_dir.join(&orig), info_dir.join(&s.file))?;
            if let Some(ev) = s.original_layout_events.take() {
                s.layout_events = ev;
            }
            if let Some(th) = &s.thumbnail {
                let _ = encoder::thumbnail(info, &info_dir.join(&s.file), (s.duration / 2.0).min(0.5), &info_dir.join(th));
            }
            Ok(())
        })?;
        Ok(m)
    }
}

pub(crate) fn render_segment(info: &FfmpegInfo, session_id: &str, segment_id: &str, layout: &Layout, progress: &dyn Fn(f64)) -> AppResult<SessionManifest> {
    let (m, seg, dir, meta) = load(session_id, segment_id)?;
    let cv = m.canvas_of(&seg);
    let (cw, ch, fps) = (cv.width, cv.height, meta.fps);
    let stem = seg.file.trim_end_matches(".mp4").to_string();
    let raw = dir.join("raw").join(format!("{stem}.relayout.mp4"));
    let muxed = dir.join("raw").join(format!("{stem}.relayout.muxed.mp4"));
    std::fs::create_dir_all(dir.join("raw"))?;

    let mut screen = match &meta.screen {
        Some(t) => Some(TrackReader::open(info, &dir.join(&t.file), t.width, t.height, None, None)?),
        None => None,
    };
    let mut camera = match &meta.camera {
        Some(t) => Some(TrackReader::open(info, &dir.join(&t.file), t.width, t.height, None, None)?),
        None => None,
    };
    let enc = SegmentEncoder::start(info, info.live_encoder(), cw, ch, fps, &raw)?;
    let mut renderer = Renderer::new(true);
    let mut fx: Option<FxProcessor> = None;
    let mut anim = SceneAnimator::default();
    let base = Instant::now();
    let mut avail = None;
    let mut last_progress = Instant::now();

    for i in 0..meta.frames as usize {
        let t = base + Duration::from_secs_f64(i as f64 / fps as f64);
        if let Some(r) = screen.as_mut() {
            r.next();
        }
        if let Some(r) = camera.as_mut() {
            r.next();
        }
        let crop = meta.crops.get(i).copied().flatten();
        let has_screen = crop.is_some() && screen.is_some();
        let has_cam = meta.camera_present.get(i).copied().unwrap_or(0) == 1 && camera.is_some();
        if avail != Some((has_screen, has_cam)) {
            anim.retarget(compute_scene(layout, cw, ch, has_screen, has_cam), avail.is_some(), t);
            avail = Some((has_screen, has_cam));
        }
        let scene = anim.current(t);
        let mut canvas = vec![0u8; (cw * ch * 4) as usize];
        let s = if has_screen { screen.as_ref().map(|r| (&r.frame, crop.unwrap())) } else { None };
        let c = if has_cam { camera.as_ref().map(|r| &r.frame) } else { None };
        let laser = meta.laser.get(i).map(Vec::as_slice).unwrap_or(&[]);
        draw(&mut renderer, &mut fx, &mut canvas, cw, ch, layout, &scene, meta.mode, s, c, laser, i as f64 / fps as f64);
        if !enc.send(Arc::new(canvas)) {
            break;
        }
        if last_progress.elapsed() >= Duration::from_millis(200) {
            last_progress = Instant::now();
            progress(0.95 * i as f64 / meta.frames.max(1) as f64);
        }
    }
    drop(screen);
    drop(camera);
    let written = enc.finish()?;
    if written < meta.frames {
        return Err(AppError::msg(format!("re-render wrote {written} of {} frames", meta.frames)));
    }

    // New video + the checkpoint's existing (already synced) audio.
    let current = dir.join(&seg.file);
    let duration = meta.frames as f64 / fps as f64;
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        raw.to_string_lossy().into(),
        "-i".into(),
        current.to_string_lossy().into(),
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "1:a:0?".into(),
        "-c".into(),
        "copy".into(),
        "-t".into(),
        format!("{duration:.6}"),
        "-movflags".into(),
        "+faststart".into(),
        muxed.to_string_lossy().into(),
    ];
    encoder::run(&info.ffmpeg, &args)?;
    let _ = std::fs::remove_file(&raw);
    progress(0.98);

    let layout = layout.clone();
    let (_, m) = storage::update_manifest(session_id, |m| {
        let s = m.segment_mut(segment_id)?;
        let file = dir.join(&s.file);
        if s.original_file.is_none() {
            let orig = format!("{stem}.original.mp4");
            std::fs::rename(&file, dir.join(&orig))?;
            s.original_file = Some(orig);
            s.original_layout_events = Some(std::mem::take(&mut s.layout_events));
        }
        std::fs::rename(&muxed, &file)?;
        s.layout_events = vec![LayoutEvent { t: 0.0, layout }];
        if let Some(th) = &s.thumbnail {
            let _ = encoder::thumbnail(info, &file, (s.duration / 2.0).min(0.5), &dir.join(th));
        }
        Ok(())
    })?;
    Ok(m)
}
