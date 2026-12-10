//! Screen / window / region capture. Backends publish BGRA frames to a [`FrameSlot`].
//!
//! * macOS: ScreenCaptureKit (displays, windows, regions via `sourceRect`, system audio).
//! * Windows: Windows.Graphics.Capture (displays, windows, GPU-cropped regions), WASAPI
//!   loopback for system audio.
//! * Linux: xcap — PipeWire ScreenCast portal on Wayland, XCB on X11; system audio from a
//!   PulseAudio/PipeWire monitor source.

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use self::windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod unsupported;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub use unsupported::*;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    /// Native pixel size.
    pub width: u32,
    pub height: u32,
    /// Global position/size in points.
    pub x: f64,
    pub y: f64,
    pub points_width: f64,
    pub points_height: f64,
    pub scale: f64,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub id: u32,
    pub title: String,
    pub app_name: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CaptureTarget {
    #[serde(rename_all = "camelCase")]
    Display { display_id: u32 },
    #[serde(rename_all = "camelCase")]
    Window { window_id: u32 },
    /// Region of a display, normalized 0..1 relative to the display.
    #[serde(rename_all = "camelCase")]
    Region { display_id: u32, x: f64, y: f64, width: f64, height: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenCaptureOptions {
    pub target: CaptureTarget,
    pub fps: u32,
    pub show_cursor: bool,
    /// Hide the recorder's own windows from the capture.
    pub exclude_self: bool,
    /// Cap the captured image's longest edge (pixels) to bound memory bandwidth.
    pub max_long_edge: u32,
}

/// Normalize a region so it lies within the unit square and is not degenerate.
pub fn clamp_region(x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
    let w = w.clamp(0.02, 1.0);
    let h = h.clamp(0.02, 1.0);
    (x.clamp(0.0, 1.0 - w), y.clamp(0.0, 1.0 - h), w, h)
}

/// Fit (w, h) inside a long-edge cap, keeping even dimensions.
pub fn cap_size(w: f64, h: f64, max_long_edge: u32) -> (u32, u32) {
    let long = w.max(h);
    let s = if long > max_long_edge as f64 { max_long_edge as f64 / long } else { 1.0 };
    let even = |v: f64| (((v * s).round() as u32) & !1).max(2);
    (even(w), even(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_and_size_helpers() {
        assert_eq!(clamp_region(0.9, 0.9, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5));
        assert_eq!(cap_size(3024.0, 1964.0, 3840), (3024, 1964));
        let (w, h) = cap_size(6016.0, 3384.0, 3840);
        assert_eq!(w, 3840);
        assert!(h % 2 == 0);
    }

    #[test]
    fn target_json_shape() {
        let t: CaptureTarget = serde_json::from_str(r#"{"kind":"region","displayId":1,"x":0.1,"y":0.2,"width":0.5,"height":0.5}"#).unwrap();
        assert!(matches!(t, CaptureTarget::Region { display_id: 1, .. }));
    }
}
