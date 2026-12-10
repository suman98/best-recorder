//! Windows backend: Windows.Graphics.Capture (via `windows-capture`) for displays, windows and
//! regions (GPU-side crop), WASAPI loopback (cpal) for system audio, and
//! `WDA_EXCLUDEFROMCAPTURE` to keep the recorder's own windows out of the recording.

use super::{cap_size, CaptureTarget, DisplayInfo, ScreenCaptureOptions, WindowInfo};
use crate::audio::InputShared;
use crate::error::{AppError, AppResult};
use crate::frame::{Frame, FrameSlot, ScreenGeometry};
use fast_image_resize as fr;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame as WcFrame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

fn monitor_rect(m: &Monitor) -> Option<RECT> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetMonitorInfoW(HMONITOR(m.as_raw_hmonitor()), &mut info) };
    ok.as_bool().then_some(info.rcMonitor)
}

fn monitors() -> AppResult<Vec<Monitor>> {
    Monitor::enumerate().map_err(|e| AppError::msg(format!("could not list displays: {e}")))
}

pub fn list_displays() -> AppResult<Vec<DisplayInfo>> {
    let primary = Monitor::primary().ok().map(|m| m.as_raw_hmonitor());
    let mut out = Vec::new();
    for (i, m) in monitors()?.iter().enumerate() {
        let Some(r) = monitor_rect(m) else { continue };
        let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        out.push(DisplayInfo {
            id: (i + 1) as u32,
            name: m.name().unwrap_or_else(|_| format!("Display {}", i + 1)),
            width: w,
            height: h,
            x: r.left as f64,
            y: r.top as f64,
            points_width: w as f64,
            points_height: h as f64,
            scale: 1.0,
            primary: Some(m.as_raw_hmonitor()) == primary,
        });
    }
    Ok(out)
}

pub fn list_windows() -> AppResult<Vec<WindowInfo>> {
    let me = std::process::id();
    let windows = Window::enumerate().map_err(|e| AppError::msg(format!("could not list windows: {e}")))?;
    Ok(windows
        .into_iter()
        .filter(|w| w.is_valid() && w.process_id().map(|p| p != me).unwrap_or(false))
        .filter_map(|w| {
            let title = w.title().ok().filter(|t| !t.trim().is_empty())?;
            let r = w.rect().ok()?;
            Some(WindowInfo {
                id: w.as_raw_hwnd() as usize as u32,
                title,
                app_name: w.process_name().unwrap_or_default().trim_end_matches(".exe").to_string(),
                x: r.left as f64,
                y: r.top as f64,
                width: (r.right - r.left) as f64,
                height: (r.bottom - r.top) as f64,
            })
        })
        .collect())
}

enum GeometrySource {
    Fixed(ScreenGeometry),
    Window(Window),
}

struct Flags {
    slot: Arc<FrameSlot>,
    failed: Arc<Mutex<Option<String>>>,
    /// Pixel crop inside the captured item (regions).
    crop: Option<(u32, u32, u32, u32)>,
    geometry: GeometrySource,
    max_long_edge: u32,
    fps: u32,
}

struct Handler {
    flags: Flags,
    scratch: Vec<u8>,
    resizer: fr::Resizer,
    last: Option<Instant>,
    logged: bool,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Flags;
    type Error = BoxError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { flags: ctx.flags, scratch: Vec::new(), resizer: fr::Resizer::new(), last: None, logged: false })
    }

    fn on_frame_arrived(&mut self, frame: &mut WcFrame, _ctl: InternalCaptureControl) -> Result<(), Self::Error> {
        // WGC delivers frames on change; pace conversion work to the target rate.
        let min = Duration::from_secs_f64(0.9 / self.flags.fps.max(1) as f64);
        if self.last.is_some_and(|t| t.elapsed() < min) {
            return Ok(());
        }
        self.last = Some(Instant::now());
        let (fw, fh) = (frame.width(), frame.height());
        let buffer = match self.flags.crop {
            Some((x, y, w, h)) => {
                let (x0, y0) = (x.min(fw.saturating_sub(2)), y.min(fh.saturating_sub(2)));
                frame.buffer_crop(x0, y0, (x0 + w).min(fw), (y0 + h).min(fh))?
            }
            None => frame.buffer()?,
        };
        let (w, h) = (buffer.width(), buffer.height());
        let data = buffer.as_nopadding_buffer(&mut self.scratch).to_vec();
        let (tw, th) = cap_size(w as f64, h as f64, self.flags.max_long_edge);
        let data = if (tw, th) != (w, h) { scale(&mut self.resizer, &data, w, h, tw, th) } else { data };
        let mut f = Frame::new(tw, th, data);
        f.geometry = match &self.flags.geometry {
            GeometrySource::Fixed(g) => Some(*g),
            GeometrySource::Window(win) => win.rect().ok().map(|r| ScreenGeometry {
                origin_x: r.left as f64,
                origin_y: r.top as f64,
                points_w: (r.right - r.left) as f64,
                points_h: (r.bottom - r.top) as f64,
            }),
        };
        if !self.logged {
            self.logged = true;
            log::info!("screen capture (WGC): first frame {tw}x{th}");
        }
        self.flags.slot.publish(f);
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        *self.flags.failed.lock() = Some("The captured window was closed.".into());
        Ok(())
    }
}

fn scale(resizer: &mut fr::Resizer, data: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    let mut out = vec![0u8; (tw * th * 4) as usize];
    if let (Ok(src), Ok(mut dst)) = (
        fr::images::ImageRef::new(w, h, data, fr::PixelType::U8x4),
        fr::images::Image::from_slice_u8(tw, th, &mut out, fr::PixelType::U8x4),
    ) {
        let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
        let _ = resizer.resize(&src, &mut dst, &opts);
    }
    out
}

pub struct ScreenCapture {
    pub slot: Arc<FrameSlot>,
    pub options: ScreenCaptureOptions,
    failed: Arc<Mutex<Option<String>>>,
    control: Option<CaptureControl<Handler, BoxError>>,
}

impl ScreenCapture {
    pub fn start(options: ScreenCaptureOptions) -> AppResult<Self> {
        let slot = FrameSlot::new();
        let failed = Arc::new(Mutex::new(None));
        let cursor = if options.show_cursor { CursorCaptureSettings::WithCursor } else { CursorCaptureSettings::WithoutCursor };
        let interval = MinimumUpdateIntervalSettings::Custom(Duration::from_secs_f64(1.0 / options.fps.max(1) as f64));
        let flags = |crop, geometry| Flags { slot: slot.clone(), failed: failed.clone(), crop, geometry, max_long_edge: options.max_long_edge, fps: options.fps };

        let control = match &options.target {
            CaptureTarget::Window { window_id } => {
                let win = Window::from_raw_hwnd(*window_id as usize as *mut std::ffi::c_void);
                if !win.is_valid() {
                    return Err(AppError::msg("that window is no longer available"));
                }
                let geo = GeometrySource::Window(Window::from_raw_hwnd(win.as_raw_hwnd()));
                start_with_fallback(win, cursor, interval, flags(None, geo))?
            }
            CaptureTarget::Display { display_id } | CaptureTarget::Region { display_id, .. } => {
                let mons = monitors()?;
                let m = *mons.get((*display_id as usize).saturating_sub(1)).ok_or_else(|| AppError::msg("display not found"))?;
                let r = monitor_rect(&m).ok_or_else(|| AppError::msg("could not read display bounds"))?;
                let (dw, dh) = ((r.right - r.left) as f64, (r.bottom - r.top) as f64);
                let (crop, geo) = match &options.target {
                    CaptureTarget::Region { x, y, width, height, .. } => {
                        let (x, y, w, h) = super::clamp_region(*x, *y, *width, *height);
                        let px = ((x * dw) as u32, (y * dh) as u32, ((w * dw) as u32).max(2) & !1, ((h * dh) as u32).max(2) & !1);
                        let g = ScreenGeometry { origin_x: r.left as f64 + x * dw, origin_y: r.top as f64 + y * dh, points_w: w * dw, points_h: h * dh };
                        (Some(px), g)
                    }
                    _ => (None, ScreenGeometry { origin_x: r.left as f64, origin_y: r.top as f64, points_w: dw, points_h: dh }),
                };
                start_with_fallback(m, cursor, interval, flags(crop, GeometrySource::Fixed(geo)))?
            }
        };
        Ok(Self { slot, options, failed, control: Some(control) })
    }

    pub fn failed(&self) -> Option<String> {
        if let Some(e) = self.failed.lock().clone() {
            return Some(e);
        }
        if self.control.as_ref().is_some_and(|c| c.is_finished()) {
            return Some("Screen capture stopped unexpectedly.".into());
        }
        None
    }
}

/// Start capture without the yellow capture border; older Windows builds reject that
/// setting, so retry with the default.
fn start_with_fallback<T>(item: T, cursor: CursorCaptureSettings, interval: MinimumUpdateIntervalSettings, flags: Flags) -> AppResult<CaptureControl<Handler, BoxError>>
where
    T: TryInto<windows_capture::settings::GraphicsCaptureItemType> + Send + Clone + 'static,
{
    let settings = |border, interval, flags| {
        Settings::new(item.clone(), cursor, border, SecondaryWindowSettings::Default, interval, DirtyRegionSettings::Default, ColorFormat::Bgra8, flags)
    };
    let retry = Flags {
        slot: flags.slot.clone(),
        failed: flags.failed.clone(),
        crop: flags.crop,
        geometry: match &flags.geometry {
            GeometrySource::Fixed(g) => GeometrySource::Fixed(*g),
            GeometrySource::Window(w) => GeometrySource::Window(Window::from_raw_hwnd(w.as_raw_hwnd())),
        },
        max_long_edge: flags.max_long_edge,
        fps: flags.fps,
    };
    match Handler::start_free_threaded(settings(DrawBorderSettings::WithoutBorder, interval, flags)) {
        Ok(c) => Ok(c),
        Err(e) => {
            log::warn!("WGC start without border failed ({e}); retrying with defaults");
            Handler::start_free_threaded(settings(DrawBorderSettings::Default, MinimumUpdateIntervalSettings::Default, retry))
                .map_err(|e| AppError::msg(format!("screen capture failed to start: {e}")))
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        if let Some(c) = self.control.take() {
            let _ = c.stop();
        }
    }
}

pub struct SystemAudioCapture {
    pub shared: Arc<InputShared>,
    _inner: crate::audio::InputCapture,
}

impl SystemAudioCapture {
    pub fn start() -> AppResult<Self> {
        let inner = crate::audio::InputCapture::start_loopback()?;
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
    true
}

/// Hide (or show) the recorder's own windows from every screen capture, including ours.
pub fn exclude_own_windows(app: &tauri::AppHandle, exclude: bool) {
    use tauri::Manager;
    let windows: Vec<_> = app.webview_windows().into_values().collect();
    let _ = app.run_on_main_thread(move || {
        for w in windows {
            if let Ok(h) = w.hwnd() {
                let affinity = if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
                if let Err(e) = unsafe { SetWindowDisplayAffinity(HWND(h.0 as _), affinity) } {
                    log::warn!("SetWindowDisplayAffinity failed: {e}");
                }
            }
        }
    });
}
