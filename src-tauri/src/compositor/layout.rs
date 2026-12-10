//! Layout model shared with the frontend (camelCase JSON) and the pure geometry that turns
//! a layout into normalized element placements (a [`Scene`]).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayoutKind {
    ScreenOnly,
    CameraOnly,
    Pip,
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraShape {
    Circle,
    Rect,
}

/// Webcam background treatment (person segmentation, macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraBackground {
    #[default]
    None,
    Blur,
    /// Cut the person out; the canvas/screen shows through.
    Remove,
    /// Replace the background with `CameraStyle::background_image`.
    Image,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraStyle {
    /// Normalized position inside the free space of the canvas (0 = left/top edge,
    /// 1 = right/bottom edge). The overlay always stays fully inside the canvas.
    pub x: f32,
    pub y: f32,
    /// Overlay width as a fraction of the canvas' shorter side.
    pub size: f32,
    /// Width / height for rectangular overlays (ignored for circles).
    pub aspect: f32,
    pub shape: CameraShape,
    /// Corner radius as a fraction of the overlay's shorter side (0..0.5).
    pub corner_radius: f32,
    /// Border width as a fraction of the canvas' shorter side.
    pub border_width: f32,
    /// `#rrggbb`
    pub border_color: String,
    pub mirror: bool,
    pub background: CameraBackground,
    /// Image id (see `backgrounds`) used when `background` is `Image`.
    pub background_image: Option<String>,
}

impl Default for CameraStyle {
    fn default() -> Self {
        Self {
            x: 0.96,
            y: 0.94,
            size: 0.26,
            aspect: 16.0 / 9.0,
            shape: CameraShape::Circle,
            corner_radius: 0.12,
            border_width: 0.004,
            border_color: "#ffffff".into(),
            mirror: true,
            background: CameraBackground::None,
            background_image: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub kind: LayoutKind,
    /// Side the camera occupies in split layouts.
    pub split_side: Side,
    /// Share of the canvas given to the camera in split layouts (0.15..0.85).
    pub split_ratio: f32,
    pub screen_visible: bool,
    pub camera_visible: bool,
    pub camera: CameraStyle,
    /// Outer margin, fraction of the canvas' shorter side.
    pub padding: f32,
    /// Spacing between split elements, fraction of the canvas' shorter side.
    pub gap: f32,
    /// Corner radius of the screen (and split camera), fraction of the canvas' shorter side.
    pub screen_radius: f32,
    /// Canvas background `#rrggbb` (also the fallback while an image is missing).
    pub background: String,
    /// Optional canvas background image id (see `backgrounds`), cover-fitted.
    pub background_image: Option<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            kind: LayoutKind::Pip,
            split_side: Side::Right,
            split_ratio: 0.35,
            screen_visible: true,
            camera_visible: true,
            camera: CameraStyle::default(),
            padding: 0.0,
            gap: 0.02,
            screen_radius: 0.0,
            background: "#0b0d12".into(),
            background_image: None,
        }
    }
}

/// Axis aligned rectangle in normalized canvas units (x,w relative to width; y,h relative to height).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn lerp(a: RectF, b: RectF, t: f32) -> RectF {
        RectF {
            x: lerp(a.x, b.x, t),
            y: lerp(a.y, b.y, t),
            w: lerp(a.w, b.w, t),
            h: lerp(a.h, b.h, t),
        }
    }
    pub fn to_px(self, cw: u32, ch: u32) -> (f32, f32, f32, f32) {
        (self.x * cw as f32, self.y * ch as f32, self.w * cw as f32, self.h * ch as f32)
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Placement of one visual element. Radius / border are fractions of the canvas' shorter side
/// so that a scene renders identically at preview and output resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
pub struct ElementState {
    pub rect: RectF,
    pub radius: f32,
    pub opacity: f32,
    pub border: f32,
}

impl ElementState {
    fn lerp(a: ElementState, b: ElementState, t: f32) -> ElementState {
        // When an element fades in from nothing, keep it at its destination rect.
        let rect = if a.opacity <= 0.001 {
            b.rect
        } else if b.opacity <= 0.001 {
            a.rect
        } else {
            RectF::lerp(a.rect, b.rect, t)
        };
        ElementState {
            rect,
            radius: lerp(a.radius, b.radius, t),
            opacity: lerp(a.opacity, b.opacity, t),
            border: lerp(a.border, b.border, t),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
pub struct Scene {
    pub screen: ElementState,
    pub camera: ElementState,
}

impl Scene {
    pub fn lerp(a: &Scene, b: &Scene, t: f32) -> Scene {
        Scene {
            screen: ElementState::lerp(a.screen, b.screen, t),
            camera: ElementState::lerp(a.camera, b.camera, t),
        }
    }
}

/// The overlay rectangle for picture-in-picture, normalized.
pub fn pip_rect(style: &CameraStyle, cw: u32, ch: u32) -> RectF {
    let (cw, ch) = (cw as f32, ch as f32);
    let m = cw.min(ch);
    let aspect = match style.shape {
        CameraShape::Circle => 1.0,
        CameraShape::Rect => style.aspect.clamp(0.4, 3.0),
    };
    let mut w = (style.size.clamp(0.05, 1.0) * m).min(cw);
    let mut h = w / aspect;
    if h > ch {
        h = ch;
        w = h * aspect;
    }
    let x = style.x.clamp(0.0, 1.0) * (cw - w);
    let y = style.y.clamp(0.0, 1.0) * (ch - h);
    RectF::new(x / cw, y / ch, w / cw, h / ch)
}

/// Compute where the screen and camera go for a layout on a canvas of `cw`×`ch`.
/// `has_screen` / `has_camera` describe which sources are actually producing frames.
pub fn compute_scene(layout: &Layout, cw: u32, ch: u32, has_screen: bool, has_camera: bool) -> Scene {
    let show_screen = layout.screen_visible && has_screen;
    let show_camera = layout.camera_visible && has_camera;
    let kind = match (layout.kind, show_screen, show_camera) {
        (_, false, false) => None,
        (LayoutKind::CameraOnly, _, true) | (_, false, true) => Some(LayoutKind::CameraOnly),
        (LayoutKind::CameraOnly, true, false) | (_, true, false) => Some(LayoutKind::ScreenOnly),
        (k, true, true) => Some(k),
    };

    let (fw, fh) = (cw as f32, ch as f32);
    let m = fw.min(fh);
    let pad = layout.padding.clamp(0.0, 0.25) * m;
    let gap = layout.gap.clamp(0.0, 0.2) * m;
    let inner = (pad, pad, (fw - 2.0 * pad).max(1.0), (fh - 2.0 * pad).max(1.0));
    let norm = |x: f32, y: f32, w: f32, h: f32| RectF::new(x / fw, y / fh, w / fw, h / fh);
    let inner_n = norm(inner.0, inner.1, inner.2, inner.3);
    let screen_radius = layout.screen_radius.clamp(0.0, 0.2);
    let border = layout.camera.border_width.clamp(0.0, 0.05);

    let pip = pip_rect(&layout.camera, cw, ch);
    let pip_radius = {
        let short = (pip.w * fw).min(pip.h * fh);
        let r = match layout.camera.shape {
            CameraShape::Circle => short / 2.0,
            CameraShape::Rect => layout.camera.corner_radius.clamp(0.0, 0.5) * short,
        };
        r / m
    };

    let hidden_screen = ElementState { rect: inner_n, radius: screen_radius, opacity: 0.0, border: 0.0 };
    let hidden_camera = ElementState { rect: pip, radius: pip_radius, opacity: 0.0, border };

    match kind {
        None => Scene { screen: hidden_screen, camera: hidden_camera },
        Some(LayoutKind::ScreenOnly) => Scene {
            screen: ElementState { rect: inner_n, radius: screen_radius, opacity: 1.0, border: 0.0 },
            camera: hidden_camera,
        },
        Some(LayoutKind::CameraOnly) => Scene {
            screen: hidden_screen,
            camera: ElementState { rect: inner_n, radius: screen_radius, opacity: 1.0, border: 0.0 },
        },
        Some(LayoutKind::Pip) => Scene {
            screen: ElementState { rect: inner_n, radius: screen_radius, opacity: 1.0, border: 0.0 },
            camera: ElementState { rect: pip, radius: pip_radius, opacity: 1.0, border },
        },
        Some(LayoutKind::Split) => {
            let ratio = layout.split_ratio.clamp(0.15, 0.85);
            let (ix, iy, iw, ih) = inner;
            let (cam, scr) = match layout.split_side {
                Side::Left | Side::Right => {
                    let cam_w = ((iw - gap) * ratio).max(1.0);
                    let scr_w = (iw - gap - cam_w).max(1.0);
                    if layout.split_side == Side::Left {
                        ((ix, iy, cam_w, ih), (ix + cam_w + gap, iy, scr_w, ih))
                    } else {
                        ((ix + scr_w + gap, iy, cam_w, ih), (ix, iy, scr_w, ih))
                    }
                }
                Side::Top | Side::Bottom => {
                    let cam_h = ((ih - gap) * ratio).max(1.0);
                    let scr_h = (ih - gap - cam_h).max(1.0);
                    if layout.split_side == Side::Top {
                        ((ix, iy, iw, cam_h), (ix, iy + cam_h + gap, iw, scr_h))
                    } else {
                        ((ix, iy + scr_h + gap, iw, cam_h), (ix, iy, iw, scr_h))
                    }
                }
            };
            Scene {
                screen: ElementState {
                    rect: norm(scr.0, scr.1, scr.2, scr.3),
                    radius: screen_radius,
                    opacity: 1.0,
                    border: 0.0,
                },
                camera: ElementState {
                    rect: norm(cam.0, cam.1, cam.2, cam.3),
                    radius: screen_radius,
                    opacity: 1.0,
                    border: 0.0,
                },
            }
        }
    }
}

pub fn parse_hex_bgra(hex: &str) -> [u8; 4] {
    let h = hex.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0);
    if h.len() < 6 {
        return [0, 0, 0, 255];
    }
    [p(4), p(2), p(0), 255]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within(r: RectF) -> bool {
        r.x >= -1e-4 && r.y >= -1e-4 && r.x + r.w <= 1.0001 && r.y + r.h <= 1.0001
    }

    #[test]
    fn pip_stays_inside_canvas_for_all_positions() {
        for &(x, y) in &[(0.0, 0.0), (1.0, 1.0), (0.5, 0.5), (2.0, -1.0)] {
            let style = CameraStyle { x, y, size: 0.4, ..Default::default() };
            for &(w, h) in &[(1920, 1080), (1080, 1920), (1080, 1080)] {
                let r = pip_rect(&style, w, h);
                assert!(within(r), "{r:?} for {w}x{h}");
                // circle overlays are square in pixels
                assert!(((r.w * w as f32) - (r.h * h as f32)).abs() < 0.5);
            }
        }
    }

    #[test]
    fn split_partitions_canvas_without_overlap() {
        let mut l = Layout { kind: LayoutKind::Split, gap: 0.0, ..Default::default() };
        for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
            l.split_side = side;
            let s = compute_scene(&l, 1920, 1080, true, true);
            let area = s.screen.rect.w * s.screen.rect.h + s.camera.rect.w * s.camera.rect.h;
            assert!((area - 1.0).abs() < 1e-3, "{side:?} area {area}");
            assert!(within(s.screen.rect) && within(s.camera.rect));
        }
    }

    #[test]
    fn hidden_or_missing_sources_degrade_layout() {
        let l = Layout { kind: LayoutKind::Split, ..Default::default() };
        let s = compute_scene(&l, 1920, 1080, true, false);
        assert_eq!(s.camera.opacity, 0.0);
        assert_eq!(s.screen.opacity, 1.0);
        assert_eq!(s.screen.rect, RectF::new(0.0, 0.0, 1.0, 1.0));

        let l = Layout { screen_visible: false, ..Default::default() };
        let s = compute_scene(&l, 1920, 1080, true, true);
        assert_eq!(s.screen.opacity, 0.0);
        assert_eq!(s.camera.rect, RectF::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex_bgra("#102030"), [0x30, 0x20, 0x10, 255]);
        assert_eq!(parse_hex_bgra("bad"), [0, 0, 0, 255]);
    }
}
