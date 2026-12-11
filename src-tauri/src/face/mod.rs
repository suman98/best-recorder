//! Real-time face transformation for the webcam: tracked 3D / anime / character avatars,
//! a cartoon look for the real camera, and face-aware effects.
//!
//! ```text
//! camera frame ─► detection   (MediaPipe BlazeFace + FaceMesh via tract, or Apple Vision)
//!              ─► tracking    (ROI tracking, One Euro smoothing, 3D head pose, loss handling)
//!              ─► expression  (blinks, gaze, mouth, smile, brows, mood; self-calibrating)
//!              ─► avatar      (vector-rendered 3D-projected avatar driven by pose + expression)
//!                 effects     (anime eyes, cartoon shading, skin, light, outlines, overlays)
//!              ─► pipeline    (mode switching with cross-fades, fallbacks, status)
//! ```
//!
//! Everything runs locally on the camera-effects thread (`recorder::camera_fx_loop`), so face
//! processing can never stall screen recording: the compositor always takes the newest
//! processed camera frame and falls back to the raw camera when processing lags.

pub mod avatar;
pub mod detection;
pub mod effects;
pub mod expression;
pub mod hand_tracking;
pub mod likeness;
pub mod pipeline;
#[cfg(test)]
mod preview_tests;
pub mod tracking;

use serde::{Deserialize, Serialize};
use std::ops::{Add, Mul, Sub};

// ------------------------------------------------------------------ settings

/// What the webcam shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FaceMode {
    /// The real camera (face effects may still apply).
    #[default]
    Original,
    /// A shaded, 3D-projected human avatar.
    Avatar3d,
    /// An anime-style character.
    Anime,
    /// The real camera drawn as a cartoon / illustration.
    Cartoon,
    /// A predefined virtual character (cat, robot, alien, ...).
    Character,
    /// The user's own avatar (created in the editor or imported).
    Custom,
}

impl FaceMode {
    pub fn is_avatar(self) -> bool {
        matches!(self, FaceMode::Avatar3d | FaceMode::Anime | FaceMode::Character | FaceMode::Custom)
    }
}

/// How an avatar is placed in the camera picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AvatarPlacement {
    /// The whole character (head and shoulders) on its own backdrop; the room is hidden.
    #[default]
    Character,
    /// Only the head, drawn over your real head in the live camera.
    Face,
}

/// Which landmark engine tracks the face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackingEngine {
    /// MediaPipe when its models are installed, otherwise Apple Vision on macOS.
    #[default]
    Auto,
    /// MediaPipe FaceMesh (468 points, CPU, every platform).
    MediaPipe,
    /// Apple Vision face landmarks (Neural Engine / GPU, macOS only).
    Vision,
}

/// Optional effects. Strengths are 0..1 (0 = off). Effects that work on the camera picture
/// apply in Original and Cartoon modes; outlines and animated expressions also decorate
/// avatars.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FaceEffects {
    pub anime_eyes: f32,
    pub cartoon_shading: f32,
    pub smooth_skin: f32,
    pub enhance: f32,
    pub lighting: f32,
    pub outlines: bool,
    pub animated_expressions: bool,
}

impl Default for FaceEffects {
    fn default() -> Self {
        Self { anime_eyes: 0.0, cartoon_shading: 0.0, smooth_skin: 0.0, enhance: 0.0, lighting: 0.0, outlines: false, animated_expressions: false }
    }
}

impl FaceEffects {
    /// Any effect that needs work on the camera picture.
    pub fn any_camera(&self) -> bool {
        self.anime_eyes > 0.01 || self.cartoon_shading > 0.01 || self.smooth_skin > 0.01 || self.enhance > 0.01 || self.lighting > 0.01 || self.outlines
    }
    /// Effects that need face landmarks.
    pub fn needs_landmarks(&self) -> bool {
        self.anime_eyes > 0.01 || self.smooth_skin > 0.01 || self.enhance > 0.01 || self.lighting > 0.01 || self.animated_expressions
    }
}

/// The avatar picked for each avatar mode, so switching modes mid-recording returns to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AvatarSelection {
    pub avatar3d: String,
    pub anime: String,
    pub character: String,
    pub custom: Option<String>,
}

impl Default for AvatarSelection {
    fn default() -> Self {
        Self { avatar3d: "preset:nova".into(), anime: "preset:sakura".into(), character: "preset:mochi".into(), custom: None }
    }
}

impl AvatarSelection {
    pub fn for_mode(&self, mode: FaceMode) -> Option<&str> {
        match mode {
            FaceMode::Avatar3d => Some(&self.avatar3d),
            FaceMode::Anime => Some(&self.anime),
            FaceMode::Character => Some(&self.character),
            FaceMode::Custom => self.custom.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FaceSettings {
    pub mode: FaceMode,
    pub avatars: AvatarSelection,
    pub placement: AvatarPlacement,
    pub effects: FaceEffects,
    /// Strength of the Cartoon mode look (0..1).
    pub cartoon_strength: f32,
    /// Tracking smoothing (0 = most responsive, 1 = steadiest).
    pub smoothing: f32,
    /// Exaggerates (>1) or tones down (<1) the avatar's expressions.
    pub expressiveness: f32,
    /// Never show the real camera while an avatar is on: if tracking is lost or processing
    /// falls behind, the avatar stays (idle) instead of falling back to the webcam picture.
    pub privacy_shield: bool,
    pub engine: TrackingEngine,
    /// Background behind a whole character, for any avatar (overrides its own backdrop).
    pub backdrop: CharacterBackdrop,
    /// Hand tracking that drives the avatar's arms, hands and fingers.
    pub hands: hand_tracking::HandSettings,
}

/// A picture behind the whole character, chosen in the Face panel. With no picture the
/// avatar's own backdrop shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CharacterBackdrop {
    /// Id of a picture in the background library.
    pub image: Option<String>,
    /// 0..1.
    pub blur: f32,
    /// 0..1.
    pub dim: f32,
}

impl CharacterBackdrop {
    /// Put this backdrop on `a` (when a picture is set).
    pub fn apply(&self, a: &mut avatar::Avatar) {
        if let Some(id) = &self.image {
            a.backdrop_image = Some(id.clone());
            a.backdrop_blur = self.blur;
            a.backdrop_dim = self.dim;
        }
    }
}

impl Default for FaceSettings {
    fn default() -> Self {
        Self {
            mode: FaceMode::Original,
            avatars: AvatarSelection::default(),
            placement: AvatarPlacement::Character,
            effects: FaceEffects::default(),
            cartoon_strength: 0.8,
            smoothing: 0.5,
            expressiveness: 1.0,
            privacy_shield: false,
            engine: TrackingEngine::Auto,
            backdrop: CharacterBackdrop::default(),
            hands: hand_tracking::HandSettings::default(),
        }
    }
}

impl FaceSettings {
    pub fn sanitized(mut self) -> Self {
        let c = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.cartoon_strength = c(self.cartoon_strength);
        self.smoothing = c(self.smoothing);
        self.expressiveness = if self.expressiveness.is_finite() { self.expressiveness.clamp(0.3, 2.0) } else { 1.0 };
        let b = &mut self.backdrop;
        if b.image.as_deref().is_some_and(|id| !crate::backgrounds::valid_id(id)) {
            b.image = None;
        }
        b.blur = c(b.blur);
        b.dim = c(b.dim);
        let e = &mut self.effects;
        e.anime_eyes = c(e.anime_eyes);
        e.cartoon_shading = c(e.cartoon_shading);
        e.smooth_skin = c(e.smooth_skin);
        e.enhance = c(e.enhance);
        e.lighting = c(e.lighting);
        self.hands = self.hands.sanitized();
        self
    }

    /// Whether hand tracking should run: an avatar is on and its hands are enabled.
    pub fn wants_hands(&self) -> bool {
        self.mode.is_avatar() && self.hands.enabled && (self.hands.left || self.hands.right)
    }

    /// Whether the face pipeline has any work to do. When false the raw camera is used and
    /// no tracking runs at all.
    pub fn active(&self) -> bool {
        self.mode != FaceMode::Original || self.effects.any_camera() || self.effects.animated_expressions
    }

    /// Whether face tracking is needed for the current mode and effects.
    pub fn needs_tracking(&self) -> bool {
        self.mode.is_avatar() || self.effects.needs_landmarks() || (self.mode == FaceMode::Cartoon)
    }

    /// The shield applies only while an avatar hides the real face.
    pub fn shielded(&self) -> bool {
        self.privacy_shield && self.mode.is_avatar()
    }
}

// ------------------------------------------------------------------ geometry

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub fn len(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
    pub fn dist(self, o: Vec2) -> f32 {
        (self - o).len()
    }
    pub fn lerp(self, o: Vec2, t: f32) -> Vec2 {
        self + (o - self) * t
    }
    pub fn mid(self, o: Vec2) -> Vec2 {
        self.lerp(o, 0.5)
    }
    pub fn rotate(self, angle: f32) -> Vec2 {
        let (s, c) = angle.sin_cos();
        Vec2::new(self.x * c - self.y * s, self.x * s + self.y * c)
    }
    pub fn norm(self) -> Vec2 {
        let l = self.len();
        if l > 1e-6 {
            self * (1.0 / l)
        } else {
            Vec2::new(1.0, 0.0)
        }
    }
    pub fn perp(self) -> Vec2 {
        Vec2::new(-self.y, self.x)
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x + o.x, self.y + o.y)
    }
}
impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x - o.x, self.y - o.y)
    }
}
impl Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, k: f32) -> Vec2 {
        Vec2::new(self.x * k, self.y * k)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(self.y * o.z - self.z * o.y, self.z * o.x - self.x * o.z, self.x * o.y - self.y * o.x)
    }
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    pub fn norm(self) -> Vec3 {
        let l = self.len();
        if l > 1e-6 {
            self * (1.0 / l)
        } else {
            Vec3::new(0.0, 0.0, 1.0)
        }
    }
    pub fn xy(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, k: f32) -> Vec3 {
        Vec3::new(self.x * k, self.y * k, self.z * k)
    }
}

/// Polygon centroid (vertex average) and axis-aligned extent.
pub fn bounds(pts: &[Vec2]) -> Option<(Vec2, Vec2)> {
    let first = *pts.first()?;
    let (mut lo, mut hi) = (first, first);
    for p in pts {
        lo.x = lo.x.min(p.x);
        lo.y = lo.y.min(p.y);
        hi.x = hi.x.max(p.x);
        hi.y = hi.y.max(p.y);
    }
    Some((lo, hi))
}

pub fn centroid(pts: &[Vec2]) -> Vec2 {
    if pts.is_empty() {
        return Vec2::ZERO;
    }
    let s = pts.iter().fold(Vec2::ZERO, |a, p| a + *p);
    s * (1.0 / pts.len() as f32)
}

pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Parse `#rrggbb` into RGB.
pub fn parse_rgb(hex: &str) -> [u8; 3] {
    let h = hex.trim_start_matches('#');
    if h.len() == 6 {
        if let Ok(v) = u32::from_str_radix(h, 16) {
            return [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        }
    }
    [128, 128, 128]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_backdrop_overrides_the_avatar() {
        let mut a = avatar::Avatar::default();
        CharacterBackdrop::default().apply(&mut a);
        assert_eq!(a.backdrop_image, None, "no picture: the avatar's own backdrop");
        let b = CharacterBackdrop { image: Some("bg-0123456789abcdef.jpg".into()), blur: 0.4, dim: 0.2 };
        b.apply(&mut a);
        assert_eq!((a.backdrop_image.as_deref(), a.backdrop_blur, a.backdrop_dim), (Some("bg-0123456789abcdef.jpg"), 0.4, 0.2));
        let s = FaceSettings { backdrop: CharacterBackdrop { image: Some("../x.jpg".into()), blur: 9.0, dim: -1.0 }, ..Default::default() }.sanitized();
        assert_eq!(s.backdrop, CharacterBackdrop { image: None, blur: 1.0, dim: 0.0 });
        // Settings saved before this existed load without a picture.
        let old: FaceSettings = serde_json::from_str(r#"{"mode":"anime"}"#).unwrap();
        assert_eq!(old.backdrop, CharacterBackdrop::default());
    }

    #[test]
    fn settings_activity() {
        let mut s = FaceSettings::default();
        assert!(!s.active());
        assert!(!s.needs_tracking());
        s.effects.cartoon_shading = 0.5;
        assert!(s.active());
        assert!(!s.needs_tracking(), "cartoon shading works without landmarks");
        s.effects.anime_eyes = 0.5;
        assert!(s.needs_tracking());
        let a = FaceSettings { mode: FaceMode::Anime, privacy_shield: true, ..Default::default() };
        assert!(a.active() && a.needs_tracking() && a.shielded());
        let bad = FaceSettings { smoothing: f32::NAN, expressiveness: 9.0, ..Default::default() }.sanitized();
        assert_eq!(bad.smoothing, 0.0);
        assert_eq!(bad.expressiveness, 2.0);
    }

    #[test]
    fn settings_json_roundtrip_uses_camel_case() {
        let s = FaceSettings { mode: FaceMode::Avatar3d, ..Default::default() };
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"mode\":\"avatar3d\""), "{j}");
        assert!(j.contains("privacyShield"));
        let back: FaceSettings = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        // Missing fields fall back to defaults.
        let partial: FaceSettings = serde_json::from_str(r#"{"mode":"anime"}"#).unwrap();
        assert_eq!(partial.mode, FaceMode::Anime);
        assert_eq!(partial.avatars.anime, "preset:sakura");
    }

    #[test]
    fn vec_math() {
        let a = Vec2::new(1.0, 0.0).rotate(std::f32::consts::FRAC_PI_2);
        assert!((a.x).abs() < 1e-6 && (a.y - 1.0).abs() < 1e-6);
        assert_eq!(parse_rgb("#ff8000"), [255, 128, 0]);
        let c = Vec3::new(1.0, 0.0, 0.0).cross(Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(c, Vec3::new(0.0, 0.0, 1.0));
    }
}
