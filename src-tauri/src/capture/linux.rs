//! Linux backend (xcap): displays and regions stream through xcap's recorder — PipeWire via
//! the ScreenCast portal on Wayland, XCB on X11. Window capture polls the window image
//! (X11 only; Wayland does not allow capturing arbitrary windows). System audio uses a
//! PulseAudio/PipeWire "monitor" input when one is present.

use super::{cap_size, CaptureTarget, DisplayInfo, ScreenCaptureOptions, WindowInfo};
use crate::audio::InputShared;
use crate::error::{AppError, AppResult};
use crate::frame::{Frame, FrameSlot, ScreenGeometry};
use fast_image_resize as fr;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn err(ctx: &str, e: impl std::fmt::Display) -> AppError {
    AppError::msg(format!("{ctx}: {e}"))
}

fn is_wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").map(|v| v.eq_ignore_ascii_case("wayland")).unwrap_or(false) || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn list_displays() -> AppResult<Vec<DisplayInfo>> {
    let monitors = xcap::Monitor::all().map_err(|e| err("could not list displays", e))?;
    Ok(monitors
        .iter()
        .filter_map(|m| {
            let (w, h) = (m.width().ok()?, m.height().ok()?);
            let scale = m.scale_factor().unwrap_or(1.0) as f64;
            Some(DisplayInfo {
                id: m.id().ok()?,
                name: m.friendly_name().or_else(|_| m.name()).unwrap_or_else(|_| "Display".into()),
                width: (w as f64 * scale).round() as u32,
                height: (h as f64 * scale).round() as u32,
                x: m.x().unwrap_or(0) as f64,
                y: m.y().unwrap_or(0) as f64,
                points_width: w as f64,
                points_height: h as f64,
                scale,
                primary: m.is_primary().unwrap_or(false),
            })
        })
        .collect())
}

pub fn list_windows() -> AppResult<Vec<WindowInfo>> {
    if is_wayland() {
        return Ok(vec![]);
    }
    let me = std::process::id();
    let windows = xcap::Window::all().map_err(|e| err("could not list windows", e))?;
    Ok(windows
        .iter()
        .filter(|w| !w.is_minimized().unwrap_or(false) && w.pid().map(|p| p != me).unwrap_or(true))
        .filter_map(|w| {
            let title = w.title().ok().filter(|t| !t.trim().is_empty())?;
            Some(WindowInfo {
                id: w.id().ok()?,
                title,
                app_name: w.app_name().unwrap_or_default(),
                x: w.x().ok()? as f64,
                y: w.y().ok()? as f64,
                width: w.width().ok()? as f64,
                height: w.height().ok()? as f64,
            })
        })
        .collect())
}

/// RGBA (xcap) → BGRA, optional crop (pixels), then cap the long edge.
fn convert(resizer: &mut fr::Resizer, rgba: &[u8], w: u32, h: u32, crop: Option<(u32, u32, u32, u32)>, max_long_edge: u32) -> Option<Frame> {
    let (cx, cy, cw, ch) = crop.map(|(x, y, cw, ch)| (x.min(w - 1), y.min(h - 1), cw, ch)).unwrap_or((0, 0, w, h));
    let (cw, ch) = (cw.min(w - cx).max(2) & !1, ch.min(h - cy).max(2) & !1);
    let mut out = Vec::with_capacity((cw * ch * 4) as usize);
    for y in cy..cy + ch {
        let row = &rgba.get(((y * w + cx) * 4) as usize..((y * w + cx + cw) * 4) as usize)?;
        for px in row.chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
    }
    let (tw, th) = cap_size(cw as f64, ch as f64, max_long_edge);
    if (tw, th) == (cw, ch) {
        return Some(Frame::new(cw, ch, out));
    }
    let mut scaled = vec![0u8; (tw * th * 4) as usize];
    let src = fr::images::ImageRef::new(cw, ch, &out, fr::PixelType::U8x4).ok()?;
    let mut dst = fr::images::Image::from_slice_u8(tw, th, &mut scaled, fr::PixelType::U8x4).ok()?;
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
    resizer.resize(&src, &mut dst, &opts).ok()?;
    Some(Frame::new(tw, th, scaled))
}

pub struct ScreenCapture {
    pub slot: Arc<FrameSlot>,
    pub options: ScreenCaptureOptions,
    failed: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    recorder: Option<xcap::VideoRecorder>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScreenCapture {
    pub fn start(options: ScreenCaptureOptions) -> AppResult<Self> {
        let slot = FrameSlot::new();
        let failed = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let interval = Duration::from_secs_f64(1.0 / options.fps.max(1) as f64);
        let max_long = options.max_long_edge;
        let (s, f, st) = (slot.clone(), failed.clone(), stop.clone());

        let (recorder, thread) = match options.target.clone() {
            CaptureTarget::Window { window_id } => {
                if is_wayland() {
                    return Err(AppError::msg("Window capture is not available on Wayland. Capture the display or a region instead."));
                }
                let win = xcap::Window::all()
                    .map_err(|e| err("could not list windows", e))?
                    .into_iter()
                    .find(|w| w.id().ok() == Some(window_id))
                    .ok_or_else(|| AppError::msg("that window is no longer available"))?;
                let t = std::thread::Builder::new().name("screen-capture".into()).spawn(move || {
                    let mut resizer = fr::Resizer::new();
                    let mut logged = false;
                    while !st.load(Ordering::Relaxed) {
                        let t0 = Instant::now();
                        match win.capture_image() {
                            Ok(img) => {
                                let (w, h) = img.dimensions();
                                if let Some(mut frame) = convert(&mut resizer, img.as_raw(), w, h, None, max_long) {
                                    frame.geometry = Some(ScreenGeometry {
                                        origin_x: win.x().unwrap_or(0) as f64,
                                        origin_y: win.y().unwrap_or(0) as f64,
                                        points_w: w as f64,
                                        points_h: h as f64,
                                    });
                                    if !logged {
                                        logged = true;
                                        log::info!("window capture: first frame {}x{}", frame.width, frame.height);
                                    }
                                    s.publish(frame);
                                }
                            }
                            Err(e) => {
                                *f.lock() = Some(format!("The captured window is no longer available ({e})."));
                                return;
                            }
                        }
                        if let Some(rest) = interval.checked_sub(t0.elapsed()) {
                            std::thread::sleep(rest);
                        }
                    }
                })?;
                (None, t)
            }
            CaptureTarget::Display { display_id } | CaptureTarget::Region { display_id, .. } => {
                let monitor = xcap::Monitor::all()
                    .map_err(|e| err("could not list displays", e))?
                    .into_iter()
                    .find(|m| m.id().ok() == Some(display_id))
                    .ok_or_else(|| AppError::msg("display not found"))?;
                let (mx, my) = (monitor.x().unwrap_or(0) as f64, monitor.y().unwrap_or(0) as f64);
                let (mw, mh) = (monitor.width().unwrap_or(1) as f64, monitor.height().unwrap_or(1) as f64);
                let region = match options.target {
                    CaptureTarget::Region { x, y, width, height, .. } => Some(super::clamp_region(x, y, width, height)),
                    _ => None,
                };
                let geometry = match region {
                    Some((x, y, w, h)) => ScreenGeometry { origin_x: mx + x * mw, origin_y: my + y * mh, points_w: w * mw, points_h: h * mh },
                    None => ScreenGeometry { origin_x: mx, origin_y: my, points_w: mw, points_h: mh },
                };
                let (recorder, rx) = monitor.video_recorder().map_err(|e| err("screen capture failed to start", e))?;
                recorder.start().map_err(|e| err("screen capture failed to start", e))?;
                let t = std::thread::Builder::new().name("screen-capture".into()).spawn(move || {
                    let mut resizer = fr::Resizer::new();
                    let mut last: Option<Instant> = None;
                    let mut logged = false;
                    while !st.load(Ordering::Relaxed) {
                        let frame = match rx.recv_timeout(Duration::from_millis(250)) {
                            Ok(fr) => fr,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(_) => {
                                *f.lock() = Some("Screen capture stopped unexpectedly.".into());
                                return;
                            }
                        };
                        // The recorder may deliver faster than needed; drop surplus frames
                        // before the (costly) colour conversion.
                        if last.is_some_and(|t| t.elapsed() < interval.mul_f64(0.9)) {
                            continue;
                        }
                        last = Some(Instant::now());
                        let crop = region.map(|(x, y, w, h)| {
                            let (fw, fh) = (frame.width as f64, frame.height as f64);
                            ((x * fw) as u32, (y * fh) as u32, (w * fw) as u32, (h * fh) as u32)
                        });
                        if let Some(mut out) = convert(&mut resizer, &frame.raw, frame.width, frame.height, crop, max_long) {
                            out.geometry = Some(geometry);
                            if !logged {
                                logged = true;
                                log::info!("screen capture: first frame {}x{} (wayland: {})", out.width, out.height, is_wayland());
                            }
                            s.publish(out);
                        }
                    }
                })?;
                (Some(recorder), t)
            }
        };
        Ok(Self { slot, options, failed, stop, recorder, thread: Some(thread) })
    }

    pub fn failed(&self) -> Option<String> {
        self.failed.lock().clone()
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(r) = self.recorder.take() {
            let _ = r.stop();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// System audio through the sound server's monitor source (PulseAudio / PipeWire expose
/// one per output as an input device named "Monitor of …").
pub struct SystemAudioCapture {
    pub shared: Arc<InputShared>,
    _inner: crate::audio::InputCapture,
}

impl SystemAudioCapture {
    pub fn start() -> AppResult<Self> {
        let monitor = crate::audio::list_inputs()
            .into_iter()
            .find(|d| d.name.to_lowercase().contains("monitor"))
            .ok_or_else(|| AppError::msg("No monitor source found. Enable a PulseAudio/PipeWire monitor input to record system audio."))?;
        let inner = crate::audio::InputCapture::start_mic(Some(&monitor.id), 1.0)?;
        Ok(Self { shared: inner.shared.clone(), _inner: inner })
    }
}

pub fn system_audio_supported() -> bool {
    true
}

pub fn screen_capture_supported() -> bool {
    true
}

pub fn window_capture_supported() -> bool {
    !is_wayland()
}

/// Neither X11 nor the ScreenCast portal can hide individual windows from a capture.
pub fn exclude_own_windows(_app: &tauri::AppHandle, _exclude: bool) {}
