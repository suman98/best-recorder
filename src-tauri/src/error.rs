use serde::{Serialize, Serializer};

/// Errors surfaced to the frontend. Every variant serializes to a human readable string.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    Msg(String),
    #[error("Screen Recording permission is required. Open System Settings → Privacy & Security → Screen & System Audio Recording, enable MyEasyRecorder, then restart the app.")]
    ScreenPermission,
    #[error("Invalid state: {0}")]
    InvalidState(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("FFmpeg was not found. Install it (e.g. `brew install ffmpeg`) or set MERO_FFMPEG to the ffmpeg binary path.")]
    FfmpegMissing,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Data error: {0}")]
    Json(#[from] serde_json::Error),
}

impl AppError {
    pub fn msg(s: impl Into<String>) -> Self {
        AppError::Msg(s.into())
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
