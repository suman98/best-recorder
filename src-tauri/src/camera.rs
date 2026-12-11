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
    crate::platform::set_thread_role(crate::platform::ThreadRole::Capture);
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
                Ok(buf) => match to_bgra(&buf) {
                    Ok((w, h, data)) => {
                        failures = 0;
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

/// A camera frame as BGRA. YUYV, what most webcams deliver, is converted directly; other
/// formats go through nokhwa's decoder.
fn to_bgra(buf: &nokhwa::Buffer) -> Result<(u32, u32, Vec<u8>), String> {
    let res = buf.resolution();
    let (w, h) = (res.width(), res.height());
    if buf.source_frame_format() == FrameFormat::YUYV && buf.buffer().len() == (w * h * 2) as usize {
        let mut out = Vec::new();
        yuyv_to_bgra(buf.buffer(), &mut out);
        return Ok((w, h, out));
    }
    let img = buf.decode_image::<RgbAFormat>().map_err(|e| e.to_string())?;
    let (w, h) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Ok((w, h, data))
}

/// YUYV 4:2:2 (Y0 U Y1 V) to BGRA with BT.601 limited-range math, identical to nokhwa's
/// decoder but about four times faster: plain slices instead of a per-byte iterator, written
/// straight in BGRA order, split over a few threads.
pub fn yuyv_to_bgra(src: &[u8], out: &mut Vec<u8>) {
    let pairs = src.len() / 4;
    out.resize(pairs * 8, 0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 4);
    let per = pairs.div_ceil(threads).max(1);
    std::thread::scope(|sc| {
        for (s, d) in src.chunks(per * 4).zip(out.chunks_mut(per * 8)) {
            sc.spawn(move || yuyv_band(s, d));
        }
    });
}

#[inline]
fn yuyv_band(src: &[u8], dst: &mut [u8]) {
    #[inline(always)]
    fn px(c: i32, rd: i32, gd: i32, bd: i32, out: &mut [u8]) {
        out[0] = ((c + bd) >> 8).clamp(0, 255) as u8;
        out[1] = ((c + gd) >> 8).clamp(0, 255) as u8;
        out[2] = ((c + rd) >> 8).clamp(0, 255) as u8;
        out[3] = 255;
    }
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(8)) {
        let (y0, u, y1, v) = (s[0] as i32, s[1] as i32 - 128, s[2] as i32, s[3] as i32 - 128);
        let rd = 409 * v + 128;
        let gd = -100 * u - 208 * v + 128;
        let bd = 516 * u + 128;
        let (a, b) = d.split_at_mut(4);
        px((y0 - 16) * 298, rd, gd, bd, a);
        px((y1 - 16) * 298, rd, gd, bd, b);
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

#[cfg(test)]
mod tests {
    /// The fast converter must match nokhwa's decoder exactly (same colors as before).
    #[test]
    fn yuyv_matches_nokhwa() {
        let (w, h) = (64u32, 8u32);
        let mut seed = 7u32;
        let src: Vec<u8> = (0..w * h * 2)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let rgba = nokhwa::utils::yuyv422_to_rgb(&src, true).unwrap();
        let mut bgra = Vec::new();
        super::yuyv_to_bgra(&src, &mut bgra);
        assert_eq!(rgba.len(), bgra.len());
        for (a, b) in rgba.chunks_exact(4).zip(bgra.chunks_exact(4)) {
            assert_eq!([a[2], a[1], a[0], 255], [b[0], b[1], b[2], b[3]]);
        }
    }
}
