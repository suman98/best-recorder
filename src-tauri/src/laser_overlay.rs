//! Live laser pointer: tracks the mouse at ~60 Hz and shows the laser on screen in a
//! transparent, click-through window laid over the captured area, so the presenter sees what
//! the viewer will see. The compositor reads the same dots to draw the laser into the video.
//!
//! The overlay belongs to this app, so "Hide this app in the video" also keeps it out of the
//! capture. When the app is not hidden the overlay is captured with the screen; the compositor
//! then skips its own drawing so the laser is not doubled.

use crate::frame::ScreenGeometry;
use crate::laser::{LaserDot, LaserPointer};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "laser";

/// What the compositor publishes each frame and reads back.
#[derive(Default)]
pub struct LaserShared {
    /// Screen capture the laser maps into: geometry and frame size. Set while the
    /// compositor is running with the laser enabled.
    target: Mutex<Option<(ScreenGeometry, u32, u32, Instant)>>,
    /// Latest stamps, relative to the full screen frame (u, v across the frame).
    dots: Mutex<Vec<LaserDot>>,
    /// The overlay window is on screen.
    overlay_visible: AtomicBool,
}

pub static SHARED: LazyLock<LaserShared> = LazyLock::new(LaserShared::default);

/// Self-test hook: (global cursor position, left button down) used instead of the real mouse.
pub static FAKE_INPUT: Mutex<Option<((f64, f64), bool)>> = Mutex::new(None);

impl LaserShared {
    /// Called by the compositor for every rendered frame while the laser is enabled.
    pub fn publish_target(&self, geometry: ScreenGeometry, frame_w: u32, frame_h: u32) {
        *self.target.lock() = Some((geometry, frame_w, frame_h, Instant::now()));
    }

    /// Stamps for the video, relative to `crop` (x, y, w, h) of a `frame_w` × `frame_h` frame.
    pub fn dots_for_crop(&self, frame_w: u32, frame_h: u32, crop: (f64, f64, f64, f64)) -> Vec<LaserDot> {
        let (cx, cy, cw, ch) = crop;
        if cw < 1.0 || ch < 1.0 {
            return Vec::new();
        }
        self.dots
            .lock()
            .iter()
            .map(|d| LaserDot {
                u: ((d.u as f64 * frame_w as f64 - cx) / cw) as f32,
                v: ((d.v as f64 * frame_h as f64 - cy) / ch) as f32,
                ..*d
            })
            .collect()
    }

    pub fn overlay_visible(&self) -> bool {
        self.overlay_visible.load(Ordering::Relaxed)
    }
}

#[derive(Serialize, Clone, PartialEq)]
struct OverlayFrame {
    /// [u, v, size, alpha] relative to the overlay (the captured area).
    dots: Vec<[f32; 4]>,
    /// [u, v, progress] of a press that is about to turn into the laser.
    charge: Option<[f32; 3]>,
}

/// Create the (hidden) overlay window. Done at startup so per-window capture exclusion
/// (Windows) covers it like the main window.
pub fn create(app: &AppHandle) {
    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()))
        .title("Laser pointer")
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .inner_size(10.0, 10.0)
        .build();
    match built {
        Ok(w) => {
            let _ = w.set_ignore_cursor_events(true);
            #[cfg(target_os = "macos")]
            float_above_everything(&w);
        }
        Err(e) => log::warn!("laser overlay unavailable: {e}"),
    }
}

#[cfg(target_os = "macos")]
fn float_above_everything(w: &WebviewWindow) {
    let Ok(ptr) = w.ns_window().map(|p| p as usize) else { return };
    let w2 = w.clone();
    let _ = w2.run_on_main_thread(move || {
        use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
        // SAFETY: Tauri's NSWindow pointer, used on the main thread while the window lives.
        let win: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
        win.setLevel(1000); // NSScreenSaverWindowLevel: above full-screen apps and menus
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        win.setIgnoresMouseEvents(true);
        win.setHasShadow(false);
    });
}

/// Show without activating the app or taking focus from the app being presented.
fn show(w: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let Ok(ptr) = w.ns_window().map(|p| p as usize) else { return };
        let _ = w.run_on_main_thread(move || {
            // SAFETY: as above.
            let win: &objc2_app_kit::NSWindow = unsafe { &*(ptr as *const objc2_app_kit::NSWindow) };
            win.orderFrontRegardless();
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = w.show();
    }
}

fn place(w: &WebviewWindow, g: &ScreenGeometry) {
    // Capture geometry is in the same units as the cursor: points on macOS (Tauri's logical
    // units), physical pixels elsewhere.
    #[cfg(target_os = "macos")]
    {
        let _ = w.set_position(tauri::LogicalPosition::new(g.origin_x, g.origin_y));
        let _ = w.set_size(tauri::LogicalSize::new(g.points_w, g.points_h));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = w.set_position(tauri::PhysicalPosition::new(g.origin_x.round() as i32, g.origin_y.round() as i32));
        let _ = w.set_size(tauri::PhysicalSize::new(g.points_w.round() as u32, g.points_h.round() as u32));
    }
}

/// Background loop: mouse → laser state → overlay + shared dots for the compositor.
pub fn spawn(app: AppHandle) {
    std::thread::Builder::new()
        .name("laser".into())
        .spawn(move || run(app))
        .expect("spawn laser thread");
}

fn run(app: AppHandle) {
    let shared = &*SHARED;
    let mut laser = LaserPointer::default();
    let mut placed: Option<ScreenGeometry> = None;
    let mut last_sent: Option<OverlayFrame> = None;
    loop {
        let now = Instant::now();
        // Live while the compositor keeps publishing (recording or preview, laser enabled).
        let target = shared.target.lock().filter(|t| now.duration_since(t.3) < Duration::from_millis(400));
        let overlay = app.get_webview_window(LABEL);
        let Some((geometry, fw, fh, _)) = target else {
            if shared.overlay_visible.swap(false, Ordering::Relaxed) {
                if let Some(w) = &overlay {
                    let _ = w.hide();
                }
                placed = None;
            }
            shared.dots.lock().clear();
            laser = LaserPointer::default();
            last_sent = None;
            std::thread::sleep(Duration::from_millis(60));
            continue;
        };

        let fake = *FAKE_INPUT.lock();
        let (pos, down) = match fake {
            Some((p, d)) => (Some(p), d),
            None => (crate::platform::cursor_position(), crate::platform::left_button_down()),
        };
        let cursor = pos.and_then(|(x, y)| geometry.to_pixels(x, y, fw, fh));
        let full = (0.0, 0.0, fw as f64, fh as f64);
        let dots = laser.update(now, cursor, down, fw.min(fh) as f64, full);
        let charge = laser.charge(now).map(|(x, y, p)| [(x / fw as f64) as f32, (y / fh as f64) as f32, p]);
        *shared.dots.lock() = dots.clone();

        if let Some(w) = &overlay {
            if placed != Some(geometry) {
                place(w, &geometry);
                placed = Some(geometry);
            }
            if !shared.overlay_visible.swap(true, Ordering::Relaxed) {
                show(w);
            }
            let frame = OverlayFrame { dots: dots.iter().map(|d| d.to_array()).collect(), charge };
            let idle = frame.dots.is_empty() && frame.charge.is_none();
            // Send every change; once idle, send a single empty frame to clear the overlay.
            if !(idle && last_sent.as_ref().is_some_and(|f| f.dots.is_empty() && f.charge.is_none())) {
                let _ = app.emit_to(LABEL, "laser://frame", frame.clone());
                last_sent = Some(frame);
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}
