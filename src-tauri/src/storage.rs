//! On-disk layout:
//!
//! ```text
//! <Movies>/MyEasyRecorder/   (MyEasyRecorderDev/ for dev builds)
//!   sessions/<session-id>/manifest.json
//!   sessions/<session-id>/seg-001.mp4          final checkpoint (video + mixed audio)
//!   sessions/<session-id>/seg-001.jpg          thumbnail
//!   sessions/<session-id>/raw/seg-001.video.mp4  fragmented MP4 written live (crash safe)
//!   sessions/<session-id>/raw/seg-001.mic.wav
//!   sessions/<session-id>/raw/seg-001.system.wav
//!   exports/<title>.mp4
//! ```

use crate::error::AppResult;
use crate::segments::{load_manifest, save_manifest, SessionManifest};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};

/// Serializes all manifest read-modify-write cycles across threads.
static MANIFEST_LOCK: Mutex<()> = Mutex::new(());

/// Product name from the Tauri config: "MyEasyRecorder" for release bundles,
/// "MyEasyRecorderDev" for dev builds. Set once at startup, before anything touches disk.
static APP_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn set_app_name(name: &str) {
    let _ = APP_NAME.set(name.to_string());
}

pub fn app_name() -> &'static str {
    APP_NAME.get().map(String::as_str).unwrap_or("MyEasyRecorder")
}

pub fn base_dir() -> PathBuf {
    if let Ok(p) = std::env::var("MERO_DATA_DIR") {
        return PathBuf::from(p);
    }
    dirs::video_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Movies")))
        .unwrap_or_else(std::env::temp_dir)
        .join(sanitize(app_name()))
}

pub fn sessions_dir() -> PathBuf {
    base_dir().join("sessions")
}

pub fn exports_dir() -> PathBuf {
    base_dir().join("exports")
}

pub fn session_dir(id: &str) -> PathBuf {
    sessions_dir().join(sanitize(id))
}

pub fn ensure_dirs() -> AppResult<()> {
    std::fs::create_dir_all(sessions_dir())?;
    std::fs::create_dir_all(exports_dir())?;
    Ok(())
}

/// Keep only characters that are safe in a single path component.
pub fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ' || c == '.' { c } else { '_' })
        .collect();
    let out = out.trim_matches(|c| c == '.' || c == ' ').to_string();
    if out.is_empty() {
        "untitled".into()
    } else {
        out
    }
}

/// Load, modify and atomically save a session manifest.
pub fn update_manifest<T>(id: &str, f: impl FnOnce(&mut SessionManifest) -> AppResult<T>) -> AppResult<(T, SessionManifest)> {
    let _g = MANIFEST_LOCK.lock();
    let dir = session_dir(id);
    let mut m = load_manifest(&dir)?;
    let out = f(&mut m)?;
    m.updated_at = chrono::Utc::now();
    save_manifest(&dir, &m)?;
    Ok((out, m))
}

pub fn create_session(m: &SessionManifest) -> AppResult<PathBuf> {
    let _g = MANIFEST_LOCK.lock();
    let dir = session_dir(&m.id);
    std::fs::create_dir_all(dir.join("raw"))?;
    save_manifest(&dir, m)?;
    Ok(dir)
}

pub fn read_session(id: &str) -> AppResult<SessionManifest> {
    let _g = MANIFEST_LOCK.lock();
    load_manifest(&session_dir(id))
}

pub fn list_sessions() -> Vec<SessionManifest> {
    let _g = MANIFEST_LOCK.lock();
    let mut out: Vec<SessionManifest> = std::fs::read_dir(sessions_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| load_manifest(&e.path()).ok())
        .collect();
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

pub fn delete_session(id: &str) -> AppResult<()> {
    let _g = MANIFEST_LOCK.lock();
    let dir = session_dir(id);
    if dir.starts_with(sessions_dir()) && dir.join("manifest.json").exists() {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

pub fn remove_files(dir: &Path, rel: &[&str]) {
    for r in rel {
        if r.is_empty() {
            continue;
        }
        let p = dir.join(r);
        if p.starts_with(dir) {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize;

    #[test]
    fn sanitize_blocks_traversal() {
        assert_eq!(sanitize("../../etc"), "_.._etc");
        assert_eq!(sanitize("a/b"), "a_b");
        assert_eq!(sanitize(""), "untitled");
    }
}
