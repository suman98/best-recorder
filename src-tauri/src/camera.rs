//! Webcam capture through nokhwa (AVFoundation / Media Foundation / V4L2). Frames are
//! converted to BGRA and published to a [`FrameSlot`]. A capture thread survives device
//! disconnects and reopens the camera when it comes back.

use crate::error::{AppError, AppResult};
use crate::frame::{Frame, FrameSlot};
use nokhwa::pixel_format::RgbAFormat;
use nokhwa::utils::{ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType, Resolution};
use nokhwa::Camera;
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceStatus {
    Starting,
    Active,
    Disconnected,
    Error,
}

impl DeviceStatus {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => DeviceStatus::Active,
            2 => DeviceStatus::Disconnected,
            3 => DeviceStatus::Error,
            _ => DeviceStatus::Starting,
        }
    }
}

static AUTHORIZED: AtomicBool = AtomicBool::new(false);
static AUTH_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Ask the OS for camera access (macOS shows the permission prompt once).
fn ensure_authorized() -> bool {
    #[cfg(target_os = "macos")]
    {
        if AUTHORIZED.load(Ordering::Relaxed) || nokhwa::nokhwa_check() {
            AUTHORIZED.store(true, Ordering::Relaxed);
            return true;
        }
        if !AUTH_REQUESTED.swap(true, Ordering::Relaxed) {
            nokhwa::nokhwa_initialize(|ok| AUTHORIZED.store(ok, Ordering::Relaxed));
        }
        for _ in 0..300 {
            if AUTHORIZED.load(Ordering::Relaxed) || nokhwa::nokhwa_check() {
                AUTHORIZED.store(true, Ordering::Relaxed);
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (&AUTHORIZED, &AUTH_REQUESTED);
        true
    }
}

pub fn list() -> AppResult<Vec<CameraInfo>> {
    let cams = nokhwa::query(ApiBackend::Auto).map_err(|e| AppError::msg(format!("camera query failed: {e}")))?;
    Ok(cams
        .into_iter()
        .map(|c| CameraInfo { id: c.index().to_string(), name: c.human_name() })
        .collect())
}

fn parse_index(id: &str) -> CameraIndex {
    match id.parse::<u32>() {
        Ok(i) => CameraIndex::Index(i),
        Err(_) => CameraIndex::String(id.to_string()),
    }
}

fn open(index: &CameraIndex, width: u32, height: u32) -> Result<Camera, String> {
    let attempts = [
        RequestedFormatType::Closest(CameraFormat::new(Resolution::new(width, height), FrameFormat::NV12, 30)),
        RequestedFormatType::Closest(CameraFormat::new(Resolution::new(width, height), FrameFormat::MJPEG, 30)),
        RequestedFormatType::Closest(CameraFormat::new(Resolution::new(width, height), FrameFormat::YUYV, 30)),
        RequestedFormatType::AbsoluteHighestFrameRate,
        RequestedFormatType::None,
    ];
    let mut last = String::from("no format");
    for a in attempts {
        match Camera::new(index.clone(), RequestedFormat::new::<RgbAFormat>(a)) {
            Ok(mut cam) => match cam.open_stream() {
                Ok(()) => return Ok(cam),
                Err(e) => last = e.to_string(),
            },
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

pub struct CameraCapture {
    pub id: String,
    pub slot: Arc<FrameSlot>,
    status: Arc<AtomicU8>,
    error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CameraCapture {
    pub fn start(id: &str, width: u32, height: u32) -> AppResult<Self> {
        let slot = FrameSlot::new();
        let status = Arc::new(AtomicU8::new(0));
        let error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st, er, sp) = (slot.clone(), status.clone(), error.clone(), stop.clone());
        let index = parse_index(id);
        let thread = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || capture_loop(index, width, height, s, st, er, sp))?;
        Ok(Self { id: id.to_string(), slot, status, error, stop, thread: Some(thread) })
    }

    pub fn status(&self) -> DeviceStatus {
        DeviceStatus::from_u8(self.status.load(Ordering::Relaxed))
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().clone()
    }
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn capture_loop(
    index: CameraIndex,
    width: u32,
    height: u32,
    slot: Arc<FrameSlot>,
    status: Arc<AtomicU8>,
    error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
) {
    if !ensure_authorized() {
        *error.lock() = Some("Camera access was denied. Enable it in System Settings → Privacy & Security → Camera.".into());
        status.store(3, Ordering::Relaxed);
        return;
    }
    while !stop.load(Ordering::Relaxed) {
        let mut cam = match open(&index, width, height) {
            Ok(c) => c,
            Err(e) => {
                *error.lock() = Some(format!("Camera unavailable: {e}"));
                status.store(2, Ordering::Relaxed);
                slot.clear();
                sleep_unless(&stop, Duration::from_millis(1500));
                continue;
            }
        };
        *error.lock() = None;
        log::info!("camera opened: {:?}", cam.camera_format());
        let mut failures = 0u32;
        let mut logged = false;
        while !stop.load(Ordering::Relaxed) {
            match cam.frame() {
                Ok(buf) => match buf.decode_image::<RgbAFormat>() {
                    Ok(img) => {
                        failures = 0;
                        let (w, h) = img.dimensions();
                        let mut data = img.into_raw();
                        for px in data.chunks_exact_mut(4) {
                            px.swap(0, 2);
                            px[3] = 255;
                        }
                        if !logged {
                            logged = true;
                            log::info!("camera: first frame {w}x{h}");
                        }
                        slot.publish(Frame::new(w, h, data));
                        status.store(1, Ordering::Relaxed);
                    }
                    Err(e) => {
                        failures += 1;
                        log::debug!("camera decode error: {e}");
                    }
                },
                Err(e) => {
                    failures += 1;
                    log::debug!("camera frame error: {e}");
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
            if failures > 30 {
                *error.lock() = Some("Camera disconnected".into());
                status.store(2, Ordering::Relaxed);
                slot.clear();
                break;
            }
        }
        let _ = cam.stop_stream();
        drop(cam);
        if !stop.load(Ordering::Relaxed) {
            sleep_unless(&stop, Duration::from_millis(1000));
        }
    }
}

fn sleep_unless(stop: &AtomicBool, d: Duration) {
    let steps = (d.as_millis() / 50).max(1);
    for _ in 0..steps {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
