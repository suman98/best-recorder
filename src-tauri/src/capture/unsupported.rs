//! Fallback for platforms without a native capture backend (e.g. the BSDs). Camera,
//! microphone, compositor, checkpoints and export still work; screen capture explains why
//! it is unavailable.

use super::{DisplayInfo, ScreenCaptureOptions, WindowInfo};
use crate::audio::InputShared;
use crate::error::{AppError, AppResult};
use crate::frame::FrameSlot;
use std::sync::Arc;

const MSG: &str = "Screen capture is not available on this operating system. Camera recording still works.";

pub fn list_displays() -> AppResult<Vec<DisplayInfo>> {
    Ok(vec![])
}

pub fn list_windows() -> AppResult<Vec<WindowInfo>> {
    Ok(vec![])
}

pub struct ScreenCapture {
    pub slot: Arc<FrameSlot>,
    pub options: ScreenCaptureOptions,
}

impl ScreenCapture {
    pub fn start(_options: ScreenCaptureOptions) -> AppResult<Self> {
        Err(AppError::msg(MSG))
    }
    pub fn failed(&self) -> Option<String> {
        None
    }
}

pub struct SystemAudioCapture {
    pub shared: Arc<InputShared>,
}

impl SystemAudioCapture {
    pub fn start() -> AppResult<Self> {
        Err(AppError::msg("System audio capture is not available on this operating system."))
    }
}

pub fn system_audio_supported() -> bool {
    false
}

pub fn screen_capture_supported() -> bool {
    false
}

pub fn window_capture_supported() -> bool {
    false
}

pub fn exclude_own_windows(_app: &tauri::AppHandle, _exclude: bool) {}
