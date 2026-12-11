//! Tauri command surface. Every command that touches devices, ffmpeg or the disk runs on a
//! blocking worker so the UI thread is never stalled.

use crate::audio::{self, AudioDeviceInfo};
use crate::camera::{self, CameraInfo};
use crate::capture::{self, DisplayInfo, WindowInfo};
use crate::compositor::Layout;
use crate::encoder::FfmpegInfo;
use crate::error::{AppError, AppResult};
use crate::export::{ExportManager, ExportOptions};
use crate::face::avatar::{self, Avatar};
use crate::face::pipeline::FaceStatus;
use crate::face::FaceSettings;
use crate::recorder::{Engine, RecorderStatus, SourcesStatus, StudioConfig};
use crate::relayout::RelayoutManager;
use crate::segments::{SegmentStatus, SessionManifest};
use crate::storage;
use crate::tracking::TrackingSettings;
use serde::Serialize;
use std::sync::Arc;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, State};

type Eng<'a> = State<'a, Arc<Engine>>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> AppResult<T> + Send + 'static) -> AppResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| AppError::msg(format!("worker failed: {e}")))?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Environment {
    platform: &'static str,
    ffmpeg: Option<FfmpegInfo>,
    ffmpeg_error: Option<String>,
    screen_permission: bool,
    screen_capture_supported: bool,
    system_audio_supported: bool,
    camera_effects_supported: bool,
    face_tracking: FaceTrackingSupport,
    windows_capture_supported: bool,
    data_dir: String,
    exports_dir: String,
}

/// Which face tracking engines this installation can use.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceTrackingSupport {
    /// The MediaPipe face models are installed (every platform).
    media_pipe: bool,
    /// Apple Vision face landmarks (macOS).
    vision: bool,
    /// The MediaPipe hand models are installed (hand tracking for avatars).
    hands: bool,
}

#[tauri::command]
pub async fn get_environment(engine: Eng<'_>) -> AppResult<Environment> {
    Ok(Environment {
        platform: crate::platform::platform_name(),
        ffmpeg: engine.ffmpeg(),
        ffmpeg_error: engine.ffmpeg_error(),
        screen_permission: crate::platform::screen_capture_allowed(),
        screen_capture_supported: capture::screen_capture_supported(),
        system_audio_supported: capture::system_audio_supported(),
        camera_effects_supported: crate::camera_fx::supported(),
        face_tracking: FaceTrackingSupport {
            media_pipe: crate::face::detection::models_dir().is_some(),
            vision: crate::face::detection::vision_supported(),
            hands: crate::face::hand_tracking::hand_detection::models_dir().is_some(),
        },
        windows_capture_supported: capture::window_capture_supported(),
        data_dir: storage::base_dir().to_string_lossy().into(),
        exports_dir: storage::exports_dir().to_string_lossy().into(),
    })
}

#[tauri::command]
pub async fn request_screen_permission() -> AppResult<bool> {
    blocking(|| Ok(crate::platform::request_screen_capture())).await
}

#[tauri::command]
pub async fn get_permissions() -> AppResult<crate::platform::Permissions> {
    Ok(crate::platform::permissions())
}

/// Shows the system prompt for camera or microphone access if the user was never asked.
#[tauri::command]
pub async fn request_media_permission(kind: crate::platform::MediaKind) -> AppResult<crate::platform::PermissionState> {
    blocking(move || Ok(crate::platform::request_media_permission(kind))).await
}

/// macOS applies a newly granted Screen Recording permission only after a relaunch.
#[tauri::command]
pub fn relaunch_app(app: AppHandle) {
    app.restart();
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceList {
    displays: Vec<DisplayInfo>,
    windows: Vec<WindowInfo>,
    cameras: Vec<CameraInfo>,
    microphones: Vec<AudioDeviceInfo>,
    screen_error: Option<String>,
    camera_error: Option<String>,
}

#[tauri::command]
pub async fn list_sources() -> AppResult<SourceList> {
    blocking(|| {
        let (displays, windows, screen_error) = match capture::list_displays() {
            Ok(d) => (d, capture::list_windows().unwrap_or_default(), None),
            Err(e) => (vec![], vec![], Some(e.to_string())),
        };
        let (cameras, camera_error) = match camera::list() {
            Ok(c) => (c, None),
            Err(e) => (vec![], Some(e.to_string())),
        };
        Ok(SourceList { displays, windows, cameras, microphones: audio::list_inputs(), screen_error, camera_error })
    })
    .await
}

#[tauri::command]
pub async fn configure(engine: Eng<'_>, config: StudioConfig) -> AppResult<SourcesStatus> {
    let e = engine.inner().clone();
    blocking(move || e.configure(config)).await
}

#[tauri::command]
pub async fn sources_status(engine: Eng<'_>) -> AppResult<SourcesStatus> {
    Ok(engine.sources_status())
}

#[tauri::command]
pub async fn set_layout(engine: Eng<'_>, layout: Layout, animate: bool) -> AppResult<()> {
    engine.set_layout(layout, animate);
    Ok(())
}

#[tauri::command]
pub async fn set_tracking(engine: Eng<'_>, settings: TrackingSettings) -> AppResult<()> {
    engine.set_tracking(settings);
    Ok(())
}

#[tauri::command]
pub async fn start_preview(engine: Eng<'_>, channel: Channel<InvokeResponseBody>) -> AppResult<()> {
    engine.set_preview(Some(channel));
    Ok(())
}

#[tauri::command]
pub async fn stop_preview(engine: Eng<'_>) -> AppResult<()> {
    engine.set_preview(None);
    Ok(())
}

#[tauri::command]
pub async fn screen_snapshot(display_id: u32) -> AppResult<String> {
    blocking(move || crate::recorder::snapshot_display(display_id)).await
}

#[tauri::command]
pub async fn start_recording(engine: Eng<'_>) -> AppResult<RecorderStatus> {
    let e = engine.inner().clone();
    blocking(move || e.start()).await
}

#[tauri::command]
pub async fn pause_recording(engine: Eng<'_>) -> AppResult<RecorderStatus> {
    let e = engine.inner().clone();
    blocking(move || e.pause()).await
}

#[tauri::command]
pub async fn resume_recording(engine: Eng<'_>) -> AppResult<RecorderStatus> {
    let e = engine.inner().clone();
    blocking(move || e.resume()).await
}

#[tauri::command]
pub async fn stop_recording(engine: Eng<'_>) -> AppResult<RecorderStatus> {
    let e = engine.inner().clone();
    blocking(move || e.stop()).await
}

#[tauri::command]
pub async fn recorder_status(engine: Eng<'_>) -> AppResult<RecorderStatus> {
    Ok(engine.status())
}

// ------------------------------------------------------------------ sessions / checkpoints

#[tauri::command]
pub async fn list_sessions() -> AppResult<Vec<SessionManifest>> {
    blocking(|| Ok(storage::list_sessions())).await
}

#[tauri::command]
pub async fn get_session(session_id: String) -> AppResult<SessionManifest> {
    blocking(move || storage::read_session(&session_id)).await
}

#[tauri::command]
pub async fn session_dir(session_id: String) -> AppResult<String> {
    Ok(storage::session_dir(&session_id).to_string_lossy().into())
}

fn ensure_not_active(engine: &Engine, session_id: &str) -> AppResult<()> {
    let st = engine.status();
    if engine.is_capturing() && st.session_id.as_deref() == Some(session_id) && st.state != crate::recorder::RecorderState::Paused {
        return Err(AppError::InvalidState("pause the recording before editing its checkpoints".into()));
    }
    Ok(())
}

#[tauri::command]
pub async fn rename_session(app: AppHandle, session_id: String, title: String) -> AppResult<SessionManifest> {
    blocking(move || {
        let (_, m) = storage::update_manifest(&session_id, |m| {
            let t = title.trim();
            if t.is_empty() {
                return Err(AppError::msg("title cannot be empty"));
            }
            m.title = t.chars().take(120).collect();
            Ok(())
        })?;
        let _ = app.emit("session://updated", m.clone());
        Ok(m)
    })
    .await
}

#[tauri::command]
pub async fn delete_session(engine: Eng<'_>, session_id: String) -> AppResult<()> {
    if engine.is_capturing() && engine.status().session_id.as_deref() == Some(session_id.as_str()) {
        return Err(AppError::InvalidState("stop the recording before deleting this session".into()));
    }
    blocking(move || storage::delete_session(&session_id)).await
}

#[tauri::command]
pub async fn delete_segment(
    app: AppHandle,
    engine: Eng<'_>,
    relayout: State<'_, Arc<RelayoutManager>>,
    session_id: String,
    segment_id: String,
) -> AppResult<SessionManifest> {
    ensure_not_active(&engine, &session_id)?;
    if relayout.is_busy(&session_id) {
        return Err(AppError::InvalidState("wait for the layout re-render to finish".into()));
    }
    let m = blocking(move || {
        let (seg, m) = storage::update_manifest(&session_id, |m| {
            let s = m.segment(&segment_id)?;
            if s.status == SegmentStatus::Processing {
                return Err(AppError::InvalidState("this checkpoint is still being saved".into()));
            }
            m.remove_segment(&segment_id)
        })?;
        let dir = storage::session_dir(&session_id);
        let mut files: Vec<&str> = vec![seg.file.as_str(), seg.raw_video.as_str()];
        if let Some(t) = &seg.thumbnail {
            files.push(t.as_str());
        }
        for a in &seg.raw_audio {
            files.push(a.as_str());
        }
        if let Some(o) = &seg.original_file {
            files.push(o.as_str());
        }
        let stem = seg.file.trim_end_matches(".mp4");
        let track_files: Vec<String> = ["screen.mp4", "camera.mp4", "json"].iter().map(|k| format!("tracks/{stem}.{k}")).collect();
        files.extend(track_files.iter().map(|s| s.as_str()));
        storage::remove_files(&dir, &files);
        let _ = app.emit("session://updated", m.clone());
        Ok(m)
    })
    .await?;
    // The recording clock counts kept checkpoints: drop the deleted one from it.
    engine.session_edited(&m);
    Ok(m)
}

#[tauri::command]
pub async fn reorder_segments(app: AppHandle, engine: Eng<'_>, session_id: String, order: Vec<String>) -> AppResult<SessionManifest> {
    ensure_not_active(&engine, &session_id)?;
    blocking(move || {
        let (_, m) = storage::update_manifest(&session_id, |m| m.reorder(&order))?;
        let _ = app.emit("session://updated", m.clone());
        Ok(m)
    })
    .await
}

#[tauri::command]
pub async fn trim_segment(app: AppHandle, session_id: String, segment_id: String, start: f64, end: f64) -> AppResult<SessionManifest> {
    blocking(move || {
        let (_, m) = storage::update_manifest(&session_id, |m| m.trim(&segment_id, start, end))?;
        let _ = app.emit("session://updated", m.clone());
        Ok(m)
    })
    .await
}

// ------------------------------------------------------------------ export

#[tauri::command]
pub async fn start_export(
    app: AppHandle,
    engine: Eng<'_>,
    exports: State<'_, Arc<ExportManager>>,
    relayout: State<'_, Arc<RelayoutManager>>,
    session_id: String,
    options: ExportOptions,
) -> AppResult<String> {
    let info = engine.ffmpeg().ok_or(AppError::FfmpegMissing)?;
    if relayout.is_busy(&session_id) {
        return Err(AppError::InvalidState("wait for the layout re-render to finish before exporting".into()));
    }
    let mgr = exports.inner().clone();
    blocking(move || {
        let session = storage::read_session(&session_id)?;
        mgr.start(app, info, session, options)
    })
    .await
}

#[tauri::command]
pub async fn cancel_export(exports: State<'_, Arc<ExportManager>>, job_id: String) -> AppResult<()> {
    exports.cancel(&job_id)
}

// ------------------------------------------------------------------ re-layout

#[tauri::command]
pub async fn relayout_preview(
    engine: Eng<'_>,
    relayout: State<'_, Arc<RelayoutManager>>,
    session_id: String,
    segment_id: String,
    layout: Layout,
    t: f64,
) -> AppResult<String> {
    let info = engine.ffmpeg().ok_or(AppError::FfmpegMissing)?;
    let mgr = relayout.inner().clone();
    blocking(move || mgr.preview(&info, &session_id, &segment_id, &layout, t)).await
}

#[tauri::command]
pub async fn relayout_segment(
    app: AppHandle,
    engine: Eng<'_>,
    relayout: State<'_, Arc<RelayoutManager>>,
    session_id: String,
    segment_id: String,
    layout: Layout,
) -> AppResult<()> {
    ensure_not_active(&engine, &session_id)?;
    let info = engine.ffmpeg().ok_or(AppError::FfmpegMissing)?;
    let mgr = relayout.inner().clone();
    blocking(move || mgr.start(app, info, session_id, segment_id, layout)).await
}

#[tauri::command]
pub async fn revert_segment_layout(
    app: AppHandle,
    engine: Eng<'_>,
    relayout: State<'_, Arc<RelayoutManager>>,
    session_id: String,
    segment_id: String,
) -> AppResult<SessionManifest> {
    let info = engine.ffmpeg().ok_or(AppError::FfmpegMissing)?;
    let mgr = relayout.inner().clone();
    blocking(move || {
        let m = mgr.revert(&info, &session_id, &segment_id)?;
        let _ = app.emit("session://updated", m.clone());
        Ok(m)
    })
    .await
}

// ------------------------------------------------------------------ background images

/// Copy a picture into the app's background library. Returns its id.
#[tauri::command]
pub async fn import_background(path: String) -> AppResult<String> {
    blocking(move || crate::backgrounds::import(std::path::Path::new(&path))).await
}

#[tauri::command]
pub async fn list_backgrounds() -> AppResult<Vec<String>> {
    blocking(|| Ok(crate::backgrounds::list())).await
}

#[tauri::command]
pub async fn delete_background(id: String) -> AppResult<()> {
    blocking(move || crate::backgrounds::remove(&id)).await
}

// ------------------------------------------------------------------ mini recorder

/// Switch the main window between the full studio and the floating mini recorder.
/// Runs off the main thread so it can wait for window animations (leaving full screen) to end.
#[tauri::command]
pub async fn set_mini_mode(window: tauri::WebviewWindow, on: bool) -> AppResult<()> {
    blocking(move || {
        use tauri::Manager;
        let state = window.state::<crate::mini::MiniState>();
        if on {
            crate::mini::enter(&window, &state)
        } else {
            crate::mini::exit(&window, &state)
        }
    })
    .await
}

/// Open or close the checkpoint panel of the mini recorder.
#[tauri::command]
pub async fn set_mini_expanded(window: tauri::WebviewWindow, expanded: bool) -> AppResult<bool> {
    blocking(move || {
        use tauri::Manager;
        let state = window.state::<crate::mini::MiniState>();
        crate::mini::set_expanded(&window, &state, expanded)
    })
    .await
}

// ------------------------------------------------------------------ face transformation

#[tauri::command]
pub async fn set_face_settings(engine: Eng<'_>, settings: FaceSettings) -> AppResult<()> {
    engine.set_face(settings);
    Ok(())
}

#[tauri::command]
pub async fn face_status(engine: Eng<'_>) -> AppResult<FaceStatus> {
    Ok(engine.face().status())
}

/// Treat the current head pose and face as neutral.
#[tauri::command]
pub async fn calibrate_face(engine: Eng<'_>) -> AppResult<()> {
    engine.face().request_calibration();
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarLibrary {
    presets: Vec<PresetAvatar>,
    custom: Vec<Avatar>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetAvatar {
    /// The avatar mode the preset belongs to.
    category: crate::face::FaceMode,
    #[serde(flatten)]
    avatar: Avatar,
}

#[tauri::command]
pub async fn list_avatars() -> AppResult<AvatarLibrary> {
    blocking(|| {
        let presets = avatar::presets().into_iter().map(|a| PresetAvatar { category: a.category(), avatar: a }).collect();
        Ok(AvatarLibrary { presets, custom: avatar::list_custom() })
    })
    .await
}

/// Save a custom avatar (a preset or new avatar gets a new id). Returns it as saved.
#[tauri::command]
pub async fn save_avatar(avatar: Avatar) -> AppResult<Avatar> {
    blocking(move || avatar::save_custom(&avatar)).await
}

#[tauri::command]
pub async fn delete_avatar(id: String) -> AppResult<()> {
    blocking(move || avatar::delete_custom(&id)).await
}

#[tauri::command]
pub async fn import_avatar(path: String) -> AppResult<Avatar> {
    blocking(move || avatar::import(std::path::Path::new(&path))).await
}

#[tauri::command]
pub async fn export_avatar(avatar: Avatar, path: String) -> AppResult<()> {
    blocking(move || avatar::export(&avatar, std::path::Path::new(&path))).await
}

/// Scan the face in the live camera for a few seconds and build a 3D avatar that looks like
/// it. The avatar is not saved: the editor opens with it.
#[tauri::command]
pub async fn avatar_from_face(engine: Eng<'_>) -> AppResult<crate::face::likeness::FaceScan> {
    let slot = engine.camera_frames().ok_or_else(|| AppError::msg("Turn on a camera first: the avatar is made from your face in it."))?;
    let kind = engine.face().settings().engine;
    blocking(move || crate::face::likeness::scan(&slot, kind)).await
}

/// A PNG portrait of an avatar (saved or not) as a data URL.
#[tauri::command]
pub async fn render_avatar(avatar: Avatar, size: u32, yaw: Option<f32>) -> AppResult<String> {
    blocking(move || {
        let png = avatar::thumbnail_png(&avatar.sanitized(), size, yaw.unwrap_or(0.25)).ok_or_else(|| AppError::msg("could not render the avatar"))?;
        Ok(format!("data:image/png;base64,{}", crate::recorder::base64(&png)))
    })
    .await
}
