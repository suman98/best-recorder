//! ScreenCaptureKit backend.

use super::{cap_size, clamp_region, CaptureTarget, DisplayInfo, ScreenCaptureOptions, WindowInfo};
use crate::audio::InputShared;
use crate::error::{AppError, AppResult};
use crate::frame::{pack_rows, Frame, FrameSlot, ScreenGeometry};
use parking_lot::Mutex;
use screencapturekit::cm::{CMSampleBufferSCExt, SCFrameStatus};
use screencapturekit::cv::CVPixelBufferLockFlags;
use screencapturekit::prelude::*;
use screencapturekit::stream::delegate_trait::ErrorHandler;
use std::ffi::c_void;
use std::sync::Arc;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *mut c_void);
    fn CGDisplayIsBuiltin(display: u32) -> bool;
}

fn display_scale(id: u32) -> f64 {
    unsafe {
        let mode = CGDisplayCopyDisplayMode(id);
        if mode.is_null() {
            return 2.0;
        }
        let px = CGDisplayModeGetPixelWidth(mode) as f64;
        let pt = CGDisplayModeGetWidth(mode) as f64;
        CGDisplayModeRelease(mode);
        if pt > 0.0 {
            (px / pt).max(1.0)
        } else {
            1.0
        }
    }
}

fn content() -> AppResult<SCShareableContent> {
    if !crate::platform::screen_capture_allowed() {
        // Triggers the system prompt the first time; the user must restart after granting.
        crate::platform::request_screen_capture();
    }
    SCShareableContent::get().map_err(|e| {
        let s = format!("{e:?}");
        log::warn!("SCShareableContent failed (preflight={}): {s}", crate::platform::screen_capture_allowed());
        if s.contains("TCC") || s.contains("declined") || s.contains("permission") {
            AppError::ScreenPermission
        } else {
            AppError::msg(format!("ScreenCaptureKit: {s}"))
        }
    })
}

fn display_info(d: &SCDisplay, index: usize) -> DisplayInfo {
    let id = d.display_id();
    let f = d.frame();
    let scale = display_scale(id);
    let builtin = unsafe { CGDisplayIsBuiltin(id) };
    let primary = unsafe { CGMainDisplayID() } == id;
    let (w, h) = ((f.size.width * scale).round() as u32, (f.size.height * scale).round() as u32);
    DisplayInfo {
        id,
        name: format!("{} {} — {}×{}", if builtin { "Built-in Display" } else { "Display" }, index + 1, w, h),
        width: w,
        height: h,
        x: f.origin.x,
        y: f.origin.y,
        points_width: f.size.width,
        points_height: f.size.height,
        scale,
        primary,
    }
}

pub fn list_displays() -> AppResult<Vec<DisplayInfo>> {
    let c = content()?;
    let mut v: Vec<DisplayInfo> = c.displays().iter().enumerate().map(|(i, d)| display_info(d, i)).collect();
    v.sort_by_key(|d| !d.primary);
    Ok(v)
}

pub fn list_windows() -> AppResult<Vec<WindowInfo>> {
    let c = content()?;
    let me = std::process::id() as i32;
    let mut out = Vec::new();
    for w in c.windows() {
        if !w.is_on_screen() || w.window_layer() != 0 {
            continue;
        }
        let f = w.frame();
        if f.size.width < 80.0 || f.size.height < 60.0 {
            continue;
        }
        let app = w.owning_application();
        if app.as_ref().map(|a| a.process_id() == me).unwrap_or(false) {
            continue;
        }
        let app_name = app.map(|a| a.application_name()).unwrap_or_default();
        let title = w.title().unwrap_or_default();
        if title.is_empty() && app_name.is_empty() {
            continue;
        }
        out.push(WindowInfo { id: w.window_id(), title, app_name, x: f.origin.x, y: f.origin.y, width: f.size.width, height: f.size.height });
    }
    Ok(out)
}

#[derive(Clone, Copy)]
enum GeometryMode {
    Fixed(ScreenGeometry),
    /// Window capture: read the window's on-screen rect from each frame's metadata.
    Window(ScreenGeometry),
}

struct VideoHandler {
    slot: Arc<FrameSlot>,
    geometry: GeometryMode,
    first: std::sync::atomic::AtomicBool,
}

impl SCStreamOutputTrait for VideoHandler {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, output_type: SCStreamOutputType) {
        if !matches!(output_type, SCStreamOutputType::Screen) {
            return;
        }
        // Only complete frames hold the screen's content. Blank, suspended and stopped frames
        // can carry an empty (black) buffer, which shows as a flash in the recording; idle
        // frames carry nothing new. In all those cases the previous frame stays. The very first
        // frame may be marked `Started`.
        let have_frame = self.first.load(std::sync::atomic::Ordering::Relaxed);
        match sample.frame_status() {
            None | Some(SCFrameStatus::Complete) => {}
            Some(SCFrameStatus::Started) if !have_frame => {}
            Some(_) => return,
        }
        let Some(pb) = sample.pixel_buffer() else { return };
        let Ok(guard) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) else { return };
        let (w, h, stride) = (guard.width(), guard.height(), guard.bytes_per_row());
        let Some(src) = (unsafe { guard.as_slice() }) else { return };
        if w == 0 || h == 0 || src.len() < stride * h {
            return;
        }
        let data = pack_rows(src, w, h, stride);
        drop(guard);
        if !self.first.swap(true, std::sync::atomic::Ordering::Relaxed) {
            log::info!("screen capture: first frame {w}x{h}");
        }
        let mut frame = Frame::new(w as u32, h as u32, data);
        frame.geometry = Some(match self.geometry {
            GeometryMode::Fixed(g) => g,
            GeometryMode::Window(fallback) => sample
                .screen_rect()
                .filter(|r| r.size.width > 0.0)
                .map(|r| ScreenGeometry { origin_x: r.origin.x, origin_y: r.origin.y, points_w: r.size.width, points_h: r.size.height })
                .unwrap_or(fallback),
        });
        self.slot.publish(frame);
    }
}

pub struct ScreenCapture {
    stream: SCStream,
    pub slot: Arc<FrameSlot>,
    #[allow(dead_code)]
    pub options: ScreenCaptureOptions,
    error: Arc<Mutex<Option<String>>>,
}

fn self_app(c: &SCShareableContent) -> Option<SCRunningApplication> {
    let me = std::process::id() as i32;
    c.applications().into_iter().find(|a| a.process_id() == me)
}

impl ScreenCapture {
    pub fn start(options: ScreenCaptureOptions) -> AppResult<Self> {
        let c = content()?;
        let fps = options.fps.clamp(1, 120);
        let mut config = SCStreamConfiguration::new()
            .with_pixel_format(PixelFormat::BGRA)
            .with_shows_cursor(options.show_cursor)
            .with_minimum_frame_interval(&CMTime::new(1, fps as i32))
            .with_queue_depth(5);

        let me = self_app(&c);
        let (filter, geometry) = match &options.target {
            CaptureTarget::Display { display_id } | CaptureTarget::Region { display_id, .. } => {
                let d = c
                    .displays()
                    .into_iter()
                    .find(|d| d.display_id() == *display_id)
                    .ok_or_else(|| AppError::NotFound("display (was it disconnected?)".into()))?;
                let f = d.frame();
                let scale = display_scale(*display_id);
                let mut b = SCContentFilter::create().with_display(&d);
                b = match (&me, options.exclude_self) {
                    (Some(app), true) => b.with_excluding_applications(&[app], &[]),
                    _ => b.with_excluding_windows(&[]),
                };
                let filter = b.build().map_err(|e| AppError::msg(format!("capture filter: {e:?}")))?;
                let (gx, gy, pw, ph) = if let CaptureTarget::Region { x, y, width, height, .. } = options.target {
                    let (x, y, w, h) = clamp_region(x, y, width, height);
                    let local = CGRect::new(x * f.size.width, y * f.size.height, w * f.size.width, h * f.size.height);
                    config = config.with_source_rect(local);
                    (f.origin.x + local.origin.x, f.origin.y + local.origin.y, local.size.width, local.size.height)
                } else {
                    (f.origin.x, f.origin.y, f.size.width, f.size.height)
                };
                let (w, h) = cap_size(pw * scale, ph * scale, options.max_long_edge);
                config = config.with_width(w).with_height(h);
                (filter, GeometryMode::Fixed(ScreenGeometry { origin_x: gx, origin_y: gy, points_w: pw, points_h: ph }))
            }
            CaptureTarget::Window { window_id } => {
                let win = c
                    .windows()
                    .into_iter()
                    .find(|w| w.window_id() == *window_id)
                    .ok_or_else(|| AppError::NotFound("window (was it closed?)".into()))?;
                let f = win.frame();
                let filter = SCContentFilter::create().with_window(&win).build().map_err(|e| AppError::msg(format!("capture filter: {e:?}")))?;
                let scale = (filter.point_pixel_scale() as f64).max(1.0);
                let (w, h) = cap_size(f.size.width * scale, f.size.height * scale, options.max_long_edge);
                config = config.with_width(w).with_height(h);
                (
                    filter,
                    GeometryMode::Window(ScreenGeometry { origin_x: f.origin.x, origin_y: f.origin.y, points_w: f.size.width, points_h: f.size.height }),
                )
            }
        };

        let slot = FrameSlot::new();
        let error = Arc::new(Mutex::new(None));
        let err2 = error.clone();
        let delegate = ErrorHandler::new(move |e: SCError| {
            log::warn!("screen capture stopped: {e:?}");
            *err2.lock() = Some(format!("Screen capture stopped: {e:?}"));
        });
        let mut stream = SCStream::new_with_delegate(&filter, &config, delegate).map_err(|e| AppError::msg(format!("capture stream: {e:?}")))?;
        stream
            .add_output_handler(VideoHandler { slot: slot.clone(), geometry, first: Default::default() }, SCStreamOutputType::Screen)
            .map_err(|e| AppError::msg(format!("capture handler: {e:?}")))?;
        stream.start_capture().map_err(|e| {
            let s = format!("{e:?}");
            if s.contains("TCC") || s.contains("declined") {
                AppError::ScreenPermission
            } else {
                AppError::msg(format!("could not start screen capture: {s}"))
            }
        })?;
        Ok(Self { stream, slot, options, error })
    }

    /// Error reported by the system after the stream started (display removed, etc).
    pub fn failed(&self) -> Option<String> {
        self.error.lock().clone()
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        let _ = self.stream.stop_capture();
    }
}

struct AudioHandler {
    shared: Arc<InputShared>,
}

impl SCStreamOutputTrait for AudioHandler {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, output_type: SCStreamOutputType) {
        if !matches!(output_type, SCStreamOutputType::Audio) {
            return;
        }
        let Ok(list) = sample.audio_buffer_list() else { return };
        let n = list.num_buffers();
        if n == 0 {
            return;
        }
        // ScreenCaptureKit delivers 32-bit float, usually non-interleaved (one buffer per channel).
        let as_f32 = |b: &[u8]| -> Vec<f32> { b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() };
        let first = list.get(0).unwrap();
        if n >= 2 && first.number_channels == 1 {
            let l = as_f32(list.get(0).unwrap().data());
            let r = as_f32(list.get(1).unwrap().data());
            let len = l.len().min(r.len());
            let mut inter = Vec::with_capacity(len * 2);
            for i in 0..len {
                inter.push(l[i]);
                inter.push(r[i]);
            }
            self.shared.process(&inter, 2);
        } else {
            let ch = first.number_channels.max(1) as usize;
            let d = as_f32(first.data());
            if ch == 1 {
                let st: Vec<f32> = d.iter().flat_map(|s| [*s, *s]).collect();
                self.shared.process(&st, 2);
            } else if ch == 2 {
                self.shared.process(&d, 2);
            } else {
                let st: Vec<f32> = d.chunks_exact(ch).flat_map(|f| [f[0], f[1]]).collect();
                self.shared.process(&st, 2);
            }
        }
    }
}

/// System audio through ScreenCaptureKit (macOS 13+). Runs its own audio-only stream so it
/// works in every recording mode. Requires the Screen Recording permission.
pub struct SystemAudioCapture {
    stream: SCStream,
    pub shared: Arc<InputShared>,
}

impl SystemAudioCapture {
    pub fn start() -> AppResult<Self> {
        let c = content()?;
        let d = c.displays().into_iter().next().ok_or_else(|| AppError::msg("no display for system audio"))?;
        let mut b = SCContentFilter::create().with_display(&d);
        b = match self_app(&c) {
            Some(app) => b.with_excluding_applications(&[&app], &[]),
            None => b.with_excluding_windows(&[]),
        };
        let filter = b.build().map_err(|e| AppError::msg(format!("audio filter: {e:?}")))?;
        let config = SCStreamConfiguration::new()
            .with_width(16)
            .with_height(16)
            .with_minimum_frame_interval(&CMTime::new(1, 2))
            .with_captures_audio(true)
            .with_excludes_current_process_audio(true)
            .with_sample_rate(48000)
            .with_channel_count(2);
        let shared = InputShared::new(1.0);
        shared.sample_rate.store(48000, std::sync::atomic::Ordering::Relaxed);
        shared.channels.store(2, std::sync::atomic::Ordering::Relaxed);
        let mut stream = SCStream::new(&filter, &config).map_err(|e| AppError::msg(format!("audio stream: {e:?}")))?;
        stream
            .add_output_handler(AudioHandler { shared: shared.clone() }, SCStreamOutputType::Audio)
            .map_err(|e| AppError::msg(format!("audio handler: {e:?}")))?;
        stream.start_capture().map_err(|e| AppError::msg(format!("could not start system audio: {e:?}")))?;
        Ok(Self { stream, shared })
    }

}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        self.shared.sink.stop();
        let _ = self.stream.stop_capture();
    }
}

pub fn system_audio_supported() -> bool {
    true
}

pub fn screen_capture_supported() -> bool {
    true
}

pub fn window_capture_supported() -> bool {
    true
}

/// ScreenCaptureKit excludes our windows through the content filter; nothing to do here.
pub fn exclude_own_windows(_app: &tauri::AppHandle, _exclude: bool) {}
