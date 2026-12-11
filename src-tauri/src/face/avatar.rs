//! Avatars: the customizable model, ready-made presets, the user's library on disk, and the
//! real-time renderer.
//!
//! Rendering is "3D-projected vector": the head is a 3D surface (a cranium ellipsoid joined
//! to a tapering jaw, or a rounded box for robots). Eyes, brows, nose, mouth, ears, hair and
//! accessories are anchored on that surface. Each frame the head is rotated by the tracked
//! yaw / pitch / roll and perspective-projected; each feature is drawn through the local
//! tangent frame of its anchor, so it foreshortens and hides exactly as the head turns. The
//! scalp is ray-cast against the cranium per pixel, which keeps the hairline right from any
//! angle. Shapes are rasterized with tiny-skia (anti-aliased, CPU, every platform).

use super::effects::{draw_expression_overlay, OverlayOpts};
use super::expression::{Expression, MouthShape, LIP_SAMPLES};
use super::hand_tracking::hand_animation::{pose_arm, ArmSkeleton, AvatarHands, HandKind, Sleeve, FINGER_RADII, THUMB_RADIUS};
use super::hand_tracking::Side;
use super::{centroid, parse_rgb, smoothstep, AvatarPlacement, FaceMode, Vec2, Vec3};
use crate::error::{AppError, AppResult};
use crate::frame::Frame;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::path::PathBuf;
use tiny_skia::{Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, Point, RadialGradient, SpreadMode, Stroke, Transform};

// ------------------------------------------------------------------ model

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AvatarStyle {
    /// Soft 3D shading, natural proportions.
    #[default]
    Realistic,
    /// Big eyes, cel shading, outlines.
    Anime,
    /// Flat colors, bold outlines.
    Cartoon,
    /// Soft 3D toy look: round face, big glossy eyes, button nose.
    Chibi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Species {
    #[default]
    Human,
    Cat,
    Fox,
    Bear,
    Robot,
    Alien,
}

/// Character style: shapes the jaw, brows and lashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Build {
    #[default]
    Neutral,
    Feminine,
    Masculine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HairStyle {
    Short,
    Buzz,
    #[default]
    Bob,
    Long,
    Ponytail,
    Bun,
    Spiky,
    Curly,
    Twintails,
    Bald,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EyeStyle {
    #[default]
    Round,
    Almond,
    Sleepy,
    /// Large anime eyes with highlights.
    Sparkle,
    /// Slit pupils.
    Cat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Glasses {
    #[default]
    None,
    Round,
    Square,
    Sunglasses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Headwear {
    #[default]
    None,
    Beanie,
    Cap,
    Headphones,
    Bow,
    CatEars,
    Crown,
    /// Nepali Bhadgaule topi: a plain brimless cap.
    Topi,
    /// Nepali Dhaka topi: the brimless cap in patterned Dhaka cloth.
    DhakaTopi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FacialHair {
    #[default]
    None,
    Stubble,
    Beard,
    Mustache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outfit {
    #[default]
    Tee,
    Hoodie,
    Suit,
    Sweater,
    Dress,
    Jacket,
    /// Nepali daura: band collar, front closure with ties.
    Daura,
}

/// A scarf over the shoulders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scarf {
    #[default]
    None,
    /// Checked cloth.
    Plaid,
    /// Woven Dhaka pattern.
    Dhaka,
    Solid,
}

/// The face the avatar wears when yours is relaxed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RestingFace {
    #[default]
    Neutral,
    Smile,
    Smirk,
    Sleepy,
}

/// Face proportions of a human avatar, each -1..1 (0 = the style's own proportions). Set by
/// "Create from my face" and the editor's Face shape sliders.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FaceShape {
    /// Narrow (-) to wide (+) head.
    pub width: f32,
    /// Short (-) to long (+) lower face.
    pub length: f32,
    /// Tapered (-) to square (+) jaw.
    pub jaw: f32,
    /// Pointed (-) to broad (+) chin.
    pub chin: f32,
    pub eye_spacing: f32,
    /// Eyes higher (-) or lower (+) on the face.
    pub eye_height: f32,
    /// Brows closer to (-) or farther from (+) the eyes.
    pub brow_height: f32,
    /// Short (-) to long (+) nose.
    pub nose_length: f32,
    /// Mouth higher (-) or lower (+).
    pub mouth_height: f32,
    pub mouth_width: f32,
}

impl FaceShape {
    fn fields(&mut self) -> [&mut f32; 10] {
        [&mut self.width, &mut self.length, &mut self.jaw, &mut self.chin, &mut self.eye_spacing, &mut self.eye_height, &mut self.brow_height, &mut self.nose_length, &mut self.mouth_height, &mut self.mouth_width]
    }

    pub fn sanitized(mut self) -> Self {
        for v in self.fields() {
            *v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Avatar {
    pub id: String,
    pub name: String,
    pub style: AvatarStyle,
    pub species: Species,
    pub build: Build,
    /// Skin, fur or plating color.
    pub skin: String,
    pub hair: HairStyle,
    pub hair_color: String,
    pub eyes: EyeStyle,
    pub eye_color: String,
    /// Eye scale (0.7..1.5).
    pub eye_size: f32,
    /// Face proportions (humans only).
    pub shape: FaceShape,
    pub lip_color: String,
    pub resting: RestingFace,
    pub glasses: Glasses,
    pub headwear: Headwear,
    pub accessory_color: String,
    pub facial_hair: FacialHair,
    pub blush: bool,
    pub freckles: bool,
    pub earrings: bool,
    pub outfit: Outfit,
    pub outfit_color: String,
    pub scarf: Scarf,
    pub scarf_color: String,
    /// Backdrop behind the character in Character placement.
    pub backdrop: String,
    /// A picture from the background library (its id) shown instead of the backdrop color.
    /// The color still shows if the picture is missing (deleted, or a file from another
    /// computer).
    pub backdrop_image: Option<String>,
    /// How much the backdrop picture is blurred (0..1).
    pub backdrop_blur: f32,
    /// How much the backdrop picture is darkened (0..1), so the character stands out.
    pub backdrop_dim: f32,
}

impl Default for Avatar {
    fn default() -> Self {
        Self {
            id: "preset:nova".into(),
            name: "Nova".into(),
            style: AvatarStyle::Realistic,
            species: Species::Human,
            build: Build::Feminine,
            skin: "#c68a62".into(),
            hair: HairStyle::Bob,
            hair_color: "#2b1a14".into(),
            eyes: EyeStyle::Almond,
            eye_color: "#5a3a22".into(),
            eye_size: 1.0,
            shape: FaceShape::default(),
            lip_color: "#b5615b".into(),
            resting: RestingFace::Neutral,
            glasses: Glasses::None,
            headwear: Headwear::None,
            accessory_color: "#20232a".into(),
            facial_hair: FacialHair::None,
            blush: false,
            freckles: false,
            earrings: true,
            outfit: Outfit::Sweater,
            outfit_color: "#3c6e71".into(),
            scarf: Scarf::None,
            scarf_color: "#7a4632".into(),
            backdrop: "#1d2b3a".into(),
            backdrop_image: None,
            backdrop_blur: 0.0,
            backdrop_dim: 0.0,
        }
    }
}

fn valid_hex(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

impl Avatar {
    /// Which avatar mode the avatar belongs to.
    pub fn category(&self) -> FaceMode {
        match (self.species, self.style) {
            (Species::Human, AvatarStyle::Realistic | AvatarStyle::Chibi) => FaceMode::Avatar3d,
            (Species::Human, AvatarStyle::Anime) => FaceMode::Anime,
            _ => FaceMode::Character,
        }
    }

    /// Clamp numbers and replace malformed colors (imported files are untrusted).
    pub fn sanitized(mut self) -> Self {
        let d = Avatar::default();
        for (v, dv) in [
            (&mut self.skin, &d.skin),
            (&mut self.hair_color, &d.hair_color),
            (&mut self.eye_color, &d.eye_color),
            (&mut self.lip_color, &d.lip_color),
            (&mut self.accessory_color, &d.accessory_color),
            (&mut self.outfit_color, &d.outfit_color),
            (&mut self.scarf_color, &d.scarf_color),
            (&mut self.backdrop, &d.backdrop),
        ] {
            if !valid_hex(v) {
                *v = dv.clone();
            }
        }
        if self.backdrop_image.as_deref().is_some_and(|id| !crate::backgrounds::valid_id(id)) {
            self.backdrop_image = None;
        }
        let unit = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.backdrop_blur = unit(self.backdrop_blur);
        self.backdrop_dim = unit(self.backdrop_dim);
        self.eye_size = if self.eye_size.is_finite() { self.eye_size.clamp(0.7, 1.5) } else { 1.0 };
        self.shape = self.shape.sanitized();
        self.name = self.name.chars().filter(|c| !c.is_control()).take(40).collect::<String>().trim().to_string();
        if self.name.is_empty() {
            self.name = "My avatar".into();
        }
        self
    }
}

#[allow(clippy::too_many_arguments)]
fn preset(
    id: &str,
    name: &str,
    style: AvatarStyle,
    species: Species,
    build: Build,
    skin: &str,
    hair: HairStyle,
    hair_color: &str,
    eyes: EyeStyle,
    eye_color: &str,
    outfit: Outfit,
    outfit_color: &str,
    backdrop: &str,
    tweak: impl FnOnce(&mut Avatar),
) -> Avatar {
    let mut a = Avatar {
        id: format!("preset:{id}"),
        name: name.into(),
        style,
        species,
        build,
        skin: skin.into(),
        hair,
        hair_color: hair_color.into(),
        eyes,
        eye_color: eye_color.into(),
        eye_size: if style == AvatarStyle::Anime { 1.15 } else { 1.0 },
        shape: FaceShape::default(),
        lip_color: if build == Build::Feminine { "#c0605f".into() } else { "#a8645a".into() },
        resting: RestingFace::Neutral,
        glasses: Glasses::None,
        headwear: Headwear::None,
        accessory_color: "#20232a".into(),
        facial_hair: FacialHair::None,
        blush: style == AvatarStyle::Anime,
        freckles: false,
        earrings: false,
        outfit,
        outfit_color: outfit_color.into(),
        scarf: Scarf::None,
        scarf_color: "#7a4632".into(),
        backdrop: backdrop.into(),
        backdrop_image: None,
        backdrop_blur: 0.0,
        backdrop_dim: 0.0,
    };
    tweak(&mut a);
    a
}

/// Ready-made avatars, so users can start without creating one.
pub fn presets() -> Vec<Avatar> {
    use AvatarStyle::*;
    use Build::*;
    use HairStyle as H;
    use Species::*;
    vec![
        // 3D avatars
        preset("nova", "Nova", Realistic, Human, Feminine, "#c68a62", H::Bob, "#2b1a14", EyeStyle::Almond, "#5a3a22", Outfit::Sweater, "#3c6e71", "#1d2b3a", |a| {
            a.earrings = true;
        }),
        preset("atlas", "Atlas", Realistic, Human, Masculine, "#e8b996", H::Short, "#6b4a2b", EyeStyle::Round, "#4a6b8a", Outfit::Jacket, "#2f3e46", "#2b2d42", |a| {
            a.facial_hair = FacialHair::Stubble;
            a.glasses = Glasses::Square;
        }),
        preset("river", "River", Realistic, Human, Neutral, "#8d5524", H::Curly, "#1b1b1b", EyeStyle::Round, "#3b2414", Outfit::Hoodie, "#e07a5f", "#264653", |a| {
            a.headwear = Headwear::Headphones;
            a.accessory_color = "#f2f2f2".into();
        }),
        preset("sage", "Sage", Realistic, Human, Feminine, "#f1c27d", H::Long, "#d6a756", EyeStyle::Almond, "#3f7f5f", Outfit::Dress, "#7b2cbf", "#3d2c49", |a| {
            a.freckles = true;
            a.resting = RestingFace::Smile;
        }),
        preset("marcus", "Marcus", Realistic, Human, Masculine, "#5c3a21", H::Buzz, "#141414", EyeStyle::Round, "#2a1a10", Outfit::Suit, "#1d3557", "#14213d", |a| {
            a.facial_hair = FacialHair::Beard;
        }),
        // Clean-cut man in a navy suit, built from a studio portrait: proportions and colors
        // from "Create from my face" run on the photo, then tuned by eye.
        preset("leo", "Leo", Realistic, Human, Masculine, "#e4ae94", H::Short, "#24170f", EyeStyle::Almond, "#4a2a16", Outfit::Suit, "#1c2a44", "#dcd8d2", |a| {
            a.eye_size = 0.92;
            a.lip_color = "#bc705e".into();
            a.resting = RestingFace::Smile;
            a.shape = FaceShape { width: 0.05, length: 0.2, jaw: 0.2, chin: 0.3, eye_spacing: 0.0, eye_height: 0.0, brow_height: -0.6, nose_length: 0.3, mouth_height: 0.2, mouth_width: 0.1 };
        }),
        // Nepali boy in a Bhadgaule topi, daura and checked scarf, on Nepal crimson.
        preset("aarav", "Aarav", Chibi, Human, Neutral, "#f6d2b6", H::Short, "#1c1613", EyeStyle::Round, "#2b1a12", Outfit::Daura, "#3f7d52", "#d8392d", |a| {
            a.headwear = Headwear::Topi;
            a.accessory_color = "#17171b".into();
            a.scarf = Scarf::Plaid;
            a.scarf_color = "#7a4632".into();
            a.blush = true;
            a.resting = RestingFace::Smile;
            a.lip_color = "#c0463b".into();
        }),
        // Little boy with tousled brown hair, big brown eyes and a blue hoodie, on white.
        preset("milo", "Milo", Chibi, Human, Neutral, "#f9d6bd", H::Short, "#8a5530", EyeStyle::Round, "#6a3b1d", Outfit::Hoodie, "#1f5ed8", "#f5f7fb", |a| {
            a.blush = true;
            a.resting = RestingFace::Smile;
            a.eye_size = 1.15;
            a.lip_color = "#e59a8f".into();
        }),
        // Anime
        preset("sakura", "Sakura", Anime, Human, Feminine, "#ffe0d2", H::Twintails, "#f49ac2", EyeStyle::Sparkle, "#7b4fd6", Outfit::Tee, "#f7f7ff", "#ffd6e8", |a| {
            a.headwear = Headwear::Bow;
            a.accessory_color = "#e63973".into();
            a.eye_size = 1.25;
        }),
        preset("kaito", "Kaito", Anime, Human, Masculine, "#ffe3cf", H::Spiky, "#2d5bd6", EyeStyle::Sparkle, "#2aa6c9", Outfit::Jacket, "#1f2a44", "#cfe7ff", |a| {
            a.blush = false;
        }),
        preset("yuki", "Yuki", Anime, Human, Feminine, "#fff0e6", H::Long, "#e9edf5", EyeStyle::Sparkle, "#d6334a", Outfit::Hoodie, "#3a3f58", "#2b2e4a", |a| {
            a.headwear = Headwear::CatEars;
            a.accessory_color = "#e9edf5".into();
        }),
        preset("ren", "Ren", Anime, Human, Neutral, "#f3d2b9", H::Ponytail, "#3b2a20", EyeStyle::Almond, "#4a8f5a", Outfit::Suit, "#222831", "#e8e1d4", |a| {
            a.glasses = Glasses::Round;
            a.accessory_color = "#5b3a29".into();
        }),
        // Virtual characters
        preset("mochi", "Mochi", Cartoon, Cat, Neutral, "#f6c28b", H::Bald, "#c98a4b", EyeStyle::Cat, "#79c142", Outfit::Hoodie, "#ff8fab", "#fff1d6", |a| {
            a.blush = true;
        }),
        preset("ember", "Ember", Anime, Fox, Feminine, "#f08a3c", H::Bald, "#f08a3c", EyeStyle::Sparkle, "#f5c518", Outfit::Tee, "#2b2d42", "#ffe8cc", |_| {}),
        preset("bruno", "Bruno", Cartoon, Bear, Masculine, "#8b5a3c", H::Bald, "#6d452c", EyeStyle::Round, "#151515", Outfit::Sweater, "#3a86ff", "#d8f3dc", |_| {}),
        preset("bolt", "Bolt", Cartoon, Robot, Neutral, "#9aa5b1", H::Bald, "#5c6773", EyeStyle::Round, "#35e0ff", Outfit::Tee, "#4a5562", "#0f1624", |_| {}),
        preset("zib", "Zib", Cartoon, Alien, Neutral, "#8be38b", H::Bald, "#5fb35f", EyeStyle::Almond, "#0b0b0b", Outfit::Jacket, "#5a189a", "#10002b", |_| {}),
        preset("pip", "Pip", Cartoon, Human, Neutral, "#ffd3b6", H::Spiky, "#ff7f11", EyeStyle::Round, "#3a2618", Outfit::Tee, "#06d6a0", "#fef9e7", |a| {
            a.freckles = true;
        }),
    ]
}

// ------------------------------------------------------------------ library

/// Bumped whenever a custom avatar is saved or deleted, so renderers reload it.
pub static LIBRARY_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn bump_library() {
    LIBRARY_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn library_dir() -> PathBuf {
    crate::storage::base_dir().join("avatars")
}

fn file_for(id: &str) -> Option<PathBuf> {
    let key = id.strip_prefix("custom:")?;
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(library_dir().join(format!("{key}.json")))
}

pub fn new_custom_id() -> String {
    format!("custom:{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// The user's avatars, newest first.
pub fn list_custom() -> Vec<Avatar> {
    let Ok(rd) = std::fs::read_dir(library_dir()) else { return vec![] };
    let mut out: Vec<(std::time::SystemTime, Avatar)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let a: Avatar = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
            let stem = e.path().file_stem()?.to_string_lossy().to_string();
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            Some((t, Avatar { id: format!("custom:{stem}"), ..a }.sanitized()))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|(_, a)| a).collect()
}

pub fn save_custom(avatar: &Avatar) -> AppResult<Avatar> {
    let mut a = avatar.clone().sanitized();
    if !a.id.starts_with("custom:") || file_for(&a.id).is_none() {
        a.id = new_custom_id();
    }
    let path = file_for(&a.id).ok_or_else(|| AppError::msg("invalid avatar id"))?;
    std::fs::create_dir_all(library_dir())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&a)?)?;
    std::fs::rename(&tmp, &path)?;
    bump_library();
    Ok(a)
}

pub fn delete_custom(id: &str) -> AppResult<()> {
    let path = file_for(id).ok_or_else(|| AppError::msg("not a custom avatar"))?;
    let r = match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    };
    bump_library();
    r
}

/// Import an avatar file (a JSON export). Always stored as a new custom avatar.
pub fn import(path: &std::path::Path) -> AppResult<Avatar> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > 256 * 1024 {
        return Err(AppError::msg("That file is too large to be an avatar."));
    }
    let a: Avatar = serde_json::from_slice(&std::fs::read(path)?).map_err(|e| AppError::msg(format!("Not a MyEasyRecorder avatar file: {e}")))?;
    save_custom(&Avatar { id: String::new(), ..a })
}

pub fn export(avatar: &Avatar, path: &std::path::Path) -> AppResult<()> {
    let a = Avatar { id: String::new(), ..avatar.clone().sanitized() };
    std::fs::write(path, serde_json::to_vec_pretty(&a)?)?;
    Ok(())
}

/// Find an avatar by id: a preset or a saved custom avatar.
pub fn resolve(id: &str) -> Option<Avatar> {
    if id.starts_with("preset:") {
        return presets().into_iter().find(|a| a.id == id);
    }
    let path = file_for(id)?;
    let a: Avatar = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(Avatar { id: id.to_string(), ..a }.sanitized())
}

// ------------------------------------------------------------------ colors & paths

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rgb(f32, f32, f32);

impl Rgb {
    fn hex(s: &str) -> Rgb {
        let [r, g, b] = parse_rgb(s);
        Rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }
    fn shade(self, k: f32) -> Rgb {
        Rgb((self.0 * k).clamp(0.0, 1.0), (self.1 * k).clamp(0.0, 1.0), (self.2 * k).clamp(0.0, 1.0))
    }
    fn mix(self, o: Rgb, t: f32) -> Rgb {
        Rgb(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t)
    }
    fn lum(self) -> f32 {
        0.299 * self.0 + 0.587 * self.1 + 0.114 * self.2
    }
    fn c(self, a: f32) -> Color {
        Color::from_rgba(self.0, self.1, self.2, a.clamp(0.0, 1.0)).unwrap_or(Color::BLACK)
    }
}

const WHITE: Rgb = Rgb(1.0, 1.0, 1.0);
const INK: Rgb = Rgb(0.12, 0.09, 0.13);

fn p(v: Vec2) -> Point {
    Point::from_xy(v.x, v.y)
}

fn solid(c: Rgb, a: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(c.c(a));
    paint.anti_alias = true;
    paint
}

fn linear(a: Vec2, b: Vec2, stops: &[(f32, Rgb, f32)]) -> Paint<'static> {
    let stops = stops.iter().map(|(t, c, al)| GradientStop::new(*t, c.c(*al))).collect();
    let mut paint = Paint::default();
    paint.anti_alias = true;
    if let Some(sh) = LinearGradient::new(p(a), p(b), stops, SpreadMode::Pad, Transform::identity()) {
        paint.shader = sh;
    }
    paint
}

fn radial(c: Vec2, r: f32, stops: &[(f32, Rgb, f32)]) -> Paint<'static> {
    let stops = stops.iter().map(|(t, col, al)| GradientStop::new(*t, col.c(*al))).collect();
    let mut paint = Paint::default();
    paint.anti_alias = true;
    if let Some(sh) = RadialGradient::new(p(c), 0.0, p(c), r.max(0.5), stops, SpreadMode::Pad, Transform::identity()) {
        paint.shader = sh;
    }
    paint
}

/// Closed Catmull-Rom spline through `pts`.
fn smooth_closed(pts: &[Vec2]) -> Option<Path> {
    let n = pts.len();
    if n < 3 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].x, pts[0].y);
    for i in 0..n {
        let (p0, p1, p2, p3) = (pts[(i + n - 1) % n], pts[i], pts[(i + 1) % n], pts[(i + 2) % n]);
        let c1 = p1 + (p2 - p0) * (1.0 / 6.0);
        let c2 = p2 - (p3 - p1) * (1.0 / 6.0);
        pb.cubic_to(c1.x, c1.y, c2.x, c2.y, p2.x, p2.y);
    }
    pb.close();
    pb.finish()
}

/// Open Catmull-Rom spline.
fn smooth_open(pts: &[Vec2]) -> Option<Path> {
    let n = pts.len();
    if n < 2 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].x, pts[0].y);
    for i in 0..n - 1 {
        let p0 = pts[i.saturating_sub(1)];
        let (p1, p2) = (pts[i], pts[i + 1]);
        let p3 = pts[(i + 2).min(n - 1)];
        let c1 = p1 + (p2 - p0) * (1.0 / 6.0);
        let c2 = p2 - (p3 - p1) * (1.0 / 6.0);
        pb.cubic_to(c1.x, c1.y, c2.x, c2.y, p2.x, p2.y);
    }
    pb.finish()
}

fn polygon(pts: &[Vec2]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let first = pts.first()?;
    pb.move_to(first.x, first.y);
    for q in &pts[1..] {
        pb.line_to(q.x, q.y);
    }
    pb.close();
    pb.finish()
}

/// A local 2D frame: `o + ax * u + ay * v`.
#[derive(Debug, Clone, Copy)]
struct Frame2 {
    o: Vec2,
    ax: Vec2,
    ay: Vec2,
}

impl Frame2 {
    fn at(&self, u: f32, v: f32) -> Vec2 {
        self.o + self.ax * u + self.ay * v
    }
    fn map(&self, pts: &[(f32, f32)]) -> Vec<Vec2> {
        pts.iter().map(|&(u, v)| self.at(u, v)).collect()
    }
    fn mirrored(self) -> Frame2 {
        Frame2 { ax: self.ax * -1.0, ..self }
    }
    /// Ellipse of radii (ru, rv) around local (u, v).
    fn ellipse(&self, u: f32, v: f32, ru: f32, rv: f32) -> Vec<Vec2> {
        (0..20).map(|i| {
            let t = i as f32 / 20.0 * 2.0 * PI;
            self.at(u + ru * t.cos(), v + rv * t.sin())
        })
        .collect()
    }
}

fn convex_hull(mut pts: Vec<Vec2>) -> Vec<Vec2> {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    pts.dedup_by(|a, b| (a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4);
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: Vec2, a: Vec2, b: Vec2| (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
    let mut lower: Vec<Vec2> = Vec::new();
    for &q in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<Vec2> = Vec::new();
    for &q in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Drop hull vertices closer than `min` to their predecessor (keeps splines tidy).
fn thin(pts: Vec<Vec2>, min: f32) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = Vec::with_capacity(pts.len());
    for q in pts {
        if out.last().is_none_or(|l: &Vec2| l.dist(q) >= min) {
            out.push(q);
        }
    }
    if out.len() > 3 && out[0].dist(*out.last().unwrap()) < min {
        out.pop();
    }
    out
}

// ------------------------------------------------------------------ 3D head

#[derive(Debug, Clone, Copy)]
struct Shape {
    cy: f32,
    rx: f32,
    ry: f32,
    rz: f32,
    jaw_y: f32,
    chin_y: f32,
    chin_w: f32,
    jaw_pow: f32,
    /// Superellipse exponent of the horizontal cross-section (2 = round, 4 = boxy).
    ring_pow: f32,
    boxy: bool,
}

impl Shape {
    fn for_avatar(a: &Avatar) -> Shape {
        let mut s = Shape::style_base(a);
        if a.species == Species::Human {
            let k = a.shape;
            s.rx *= 1.0 + 0.1 * k.width;
            s.rz *= 1.0 + 0.04 * k.width;
            s.chin_y += LENGTH_RANGE * k.length;
            s.chin_w = (s.chin_w + 0.1 * k.chin).clamp(0.06, 0.5);
            s.jaw_pow = (s.jaw_pow + 0.8 * k.jaw).clamp(1.4, 4.0);
        }
        s
    }

    /// The species' and style's own head, before the face shape.
    fn style_base(a: &Avatar) -> Shape {
        let base = Shape { cy: -0.1, rx: 0.78, ry: 0.9, rz: 0.84, jaw_y: 0.08, chin_y: 1.0, chin_w: 0.24, jaw_pow: 2.3, ring_pow: 2.0, boxy: false };
        match a.species {
            Species::Robot => Shape { cy: -0.05, rx: 0.86, ry: 0.98, rz: 0.8, jaw_y: 0.9, chin_y: 0.95, chin_w: 0.8, jaw_pow: 2.0, ring_pow: 4.0, boxy: true },
            Species::Alien => Shape { cy: -0.25, rx: 0.9, ry: 0.95, rz: 0.86, jaw_y: 0.0, chin_y: 1.0, chin_w: 0.09, jaw_pow: 1.5, ..base },
            Species::Bear => Shape { cy: -0.02, rx: 0.86, ry: 0.98, rz: 0.84, jaw_y: 0.2, chin_y: 0.98, chin_w: 0.5, jaw_pow: 2.2, ..base },
            Species::Cat | Species::Fox => Shape { cy: -0.05, rx: 0.84, ry: 0.95, jaw_y: 0.15, chin_y: 0.95, chin_w: if a.species == Species::Fox { 0.18 } else { 0.4 }, jaw_pow: 2.0, ..base },
            Species::Human => match (a.style, a.build) {
                (AvatarStyle::Anime, Build::Masculine) => Shape { rx: 0.8, ry: 0.92, chin_w: 0.14, jaw_pow: 1.7, ..base },
                (AvatarStyle::Anime, _) => Shape { rx: 0.82, ry: 0.94, chin_w: 0.1, jaw_pow: 1.55, chin_y: 0.96, ..base },
                (AvatarStyle::Cartoon, _) => Shape { rx: 0.84, chin_w: 0.36, jaw_pow: 2.0, ..base },
                // Round and chubby: full cheeks down to a soft, wide chin.
                (AvatarStyle::Chibi, _) => Shape { cy: -0.04, rx: 0.94, ry: 0.9, rz: 0.86, jaw_y: 0.1, chin_y: 0.88, chin_w: 0.3, jaw_pow: 2.3, ..base },
                (_, Build::Masculine) => Shape { rx: 0.8, chin_w: 0.3, jaw_pow: 3.0, ..base },
                (_, Build::Feminine) => Shape { chin_w: 0.2, jaw_pow: 2.0, ..base },
                _ => base,
            },
        }
    }

    fn top(&self) -> f32 {
        self.cy - self.ry
    }

    /// Half width, half depth and depth center of the horizontal cross-section at `y`.
    fn ring(&self, y: f32) -> Option<(f32, f32, f32)> {
        if self.boxy {
            if y < self.top() || y > self.chin_y {
                return None;
            }
            let edge = ((y - self.top()).min(self.chin_y - y) / 0.25).clamp(0.0, 1.0);
            let k = 0.75 + 0.25 * (1.0 - (1.0 - edge).powi(2)).sqrt();
            return Some((self.rx * k, self.rz * k, 0.0));
        }
        let cranium = |y: f32| -> Option<(f32, f32)> {
            let t = (y - self.cy) / self.ry;
            (t.abs() < 1.0).then(|| {
                let s = (1.0 - t * t).sqrt();
                (self.rx * s, self.rz * s)
            })
        };
        if y <= self.jaw_y {
            return cranium(y).map(|(w, d)| (w, d, 0.0));
        }
        if y > self.chin_y + 1e-4 {
            return None;
        }
        let (w0, d0) = cranium(self.jaw_y)?;
        let t = ((y - self.jaw_y) / (self.chin_y - self.jaw_y)).clamp(0.0, 1.0);
        let w = self.chin_w + (w0 - self.chin_w) * (1.0 - t.powf(self.jaw_pow)).max(0.0).powf(1.0 / self.jaw_pow);
        let d = d0 * (1.0 - 0.45 * t * t);
        Some((w.max(0.02), d.max(0.05), 0.08 * t))
    }

    fn front_z(&self, x: f32, y: f32) -> f32 {
        match self.ring(y) {
            Some((w, d, zc)) => {
                let u = (x.abs() / w).min(1.0);
                zc + d * (1.0 - u.powf(self.ring_pow)).max(0.0).powf(1.0 / self.ring_pow)
            }
            None => 0.0,
        }
    }

    /// Point on the cross-section at `y`, angle `lon` (0 = front, +90° = image right).
    fn ring_point(&self, lon: f32, y: f32, r: f32, min_w: f32) -> Option<Vec3> {
        let (w, d, zc) = self.ring(y.clamp(self.top() + 0.01, self.chin_y))?;
        let (s, c) = lon.sin_cos();
        let n = self.ring_pow;
        let se = |v: f32| v.signum() * v.abs().powf(2.0 / n);
        Some(Vec3::new(se(s) * w.max(min_w) * r, y, zc + se(c) * d * r))
    }

    /// Point on the cranium ellipsoid (lat 90° = top), scaled by `r` from its center.
    fn sphere_point(&self, lon: f32, lat: f32, r: f32) -> Vec3 {
        let (sl, cl) = lon.sin_cos();
        let (sa, ca) = lat.sin_cos();
        Vec3::new(self.rx * ca * sl * r, self.cy - self.ry * sa * r, self.rz * ca * cl * r)
    }
}

/// Rotated, projected head.
struct Head {
    shape: Shape,
    m: [[f32; 3]; 3],
    c: Vec2,
    r: f32,
    f: f32,
    hull: Vec<Vec2>,
}

fn rotation(yaw: f32, pitch: f32, roll: f32) -> [[f32; 3]; 3] {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let (sr, cr) = roll.sin_cos();
    // R = Rz(roll) · Rx(pitch) · Ry(yaw), for x right, y down, z toward the viewer.
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rx = [[1.0, 0.0, 0.0], [0.0, cp, sp], [0.0, -sp, cp]];
    let rz = [[cr, -sr, 0.0], [sr, cr, 0.0], [0.0, 0.0, 1.0]];
    let mul = |a: [[f32; 3]; 3], b: [[f32; 3]; 3]| {
        let mut o = [[0.0f32; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
            }
        }
        o
    };
    mul(rz, mul(rx, ry))
}

impl Head {
    fn new(shape: Shape, pose: &AvatarPose) -> Head {
        let mut h = Head { shape, m: rotation(pose.yaw, pose.pitch, pose.roll), c: pose.center, r: pose.radius, f: 6.0, hull: vec![] };
        let mut samples = Vec::with_capacity(400);
        let (top, bottom) = (shape.top() + 0.015, shape.chin_y);
        for i in 0..=20 {
            let y = top + (bottom - top) * i as f32 / 20.0;
            for k in 0..24 {
                if let Some(q) = shape.ring_point(k as f32 / 24.0 * 2.0 * PI, y, 1.0, 0.0) {
                    samples.push(h.proj(q));
                }
            }
        }
        if !shape.boxy {
            // Round the chin and the crown.
            for k in 0..12 {
                let lon = k as f32 / 12.0 * 2.0 * PI;
                if let Some(q) = shape.ring_point(lon, bottom, 0.55, 0.0) {
                    samples.push(h.proj(Vec3::new(q.x, q.y + 0.035, q.z)));
                }
            }
            samples.push(h.proj(Vec3::new(0.0, shape.top(), 0.0)));
        }
        h.hull = thin(convex_hull(samples), (h.r * 0.03).max(1.0));
        h
    }

    fn rot(&self, v: Vec3) -> Vec3 {
        let m = &self.m;
        Vec3::new(m[0][0] * v.x + m[0][1] * v.y + m[0][2] * v.z, m[1][0] * v.x + m[1][1] * v.y + m[1][2] * v.z, m[2][0] * v.x + m[2][1] * v.y + m[2][2] * v.z)
    }

    fn rot_t(&self, v: Vec3) -> Vec3 {
        let m = &self.m;
        Vec3::new(m[0][0] * v.x + m[1][0] * v.y + m[2][0] * v.z, m[0][1] * v.x + m[1][1] * v.y + m[2][1] * v.z, m[0][2] * v.x + m[1][2] * v.y + m[2][2] * v.z)
    }

    fn proj_view(&self, v: Vec3) -> Vec2 {
        let s = self.f / (self.f - v.z).max(0.5);
        self.c + Vec2::new(v.x * s, v.y * s) * self.r
    }

    fn proj(&self, v: Vec3) -> Vec2 {
        self.proj_view(self.rot(v))
    }

    fn surf(&self, x: f32, y: f32) -> Vec3 {
        Vec3::new(x, y, self.shape.front_z(x, y))
    }

    fn normal(&self, x: f32, y: f32) -> Vec3 {
        let e = 0.01;
        let dzdx = (self.shape.front_z(x + e, y) - self.shape.front_z(x - e, y)) / (2.0 * e);
        let dzdy = (self.shape.front_z(x, y + e) - self.shape.front_z(x, y - e)) / (2.0 * e);
        Vec3::new(-dzdx, -dzdy, 1.0).norm()
    }

    /// How much a surface point faces the viewer (rotated normal z).
    fn facing(&self, x: f32, y: f32) -> f32 {
        self.rot(self.normal(x, y)).z
    }

    /// Feature frame at surface point (x, y): one local unit = `scale` head units.
    fn frame(&self, x: f32, y: f32, z_lift: f32, scale: f32) -> Frame2 {
        let e = 0.02;
        let n = self.normal(x, y);
        let at = |x: f32, y: f32| self.surf(x, y) + n * z_lift;
        let o3 = at(x, y);
        let o = self.proj(o3);
        let ax = (self.proj(at(x + e, y)) - o) * (scale / e);
        let ay = (self.proj(at(x, y + e)) - o) * (scale / e);
        Frame2 { o, ax, ay }
    }

    /// Project, moving points hidden behind the head onto its outline (keeps hair and
    /// accessories wrapped around the head instead of drawn across the face).
    fn proj_wrapped(&self, v: Vec3) -> Vec2 {
        let rv = self.rot(v);
        let q = self.proj_view(rv);
        if rv.z >= 0.0 {
            return q;
        }
        let mut dir = q - self.c;
        if dir.len() < 1e-3 {
            dir = Vec2::new(rv.x, rv.y);
        }
        let dir = dir.norm();
        let rim = self.rim_distance(dir).unwrap_or(0.0);
        self.c + dir * (q - self.c).len().max(rim)
    }

    fn rim_distance(&self, dir: Vec2) -> Option<f32> {
        let n = self.hull.len();
        let mut best: Option<f32> = None;
        for i in 0..n {
            let (a, b) = (self.hull[i] - self.c, self.hull[(i + 1) % n] - self.c);
            let e = b - a;
            let den = dir.x * e.y - dir.y * e.x;
            if den.abs() < 1e-6 {
                continue;
            }
            let t = (a.x * e.y - a.y * e.x) / den;
            let s = (a.x * dir.y - a.y * dir.x) / den;
            if t > 0.0 && (-1e-4..=1.0001).contains(&s) {
                best = Some(best.map_or(t, |b: f32| b.max(t)));
            }
        }
        best
    }

    /// Head-local up vector in screen space (unit).
    fn up(&self) -> Vec2 {
        let a = self.proj(Vec3::new(0.0, 0.0, 0.0));
        let b = self.proj(Vec3::new(0.0, -1.0, 0.0));
        (b - a).norm()
    }
}

// ------------------------------------------------------------------ hair specs

#[derive(Debug, Clone, Copy)]
enum HairPt {
    /// On the cranium: lon°, lat°, radius scale.
    S(f32, f32, f32),
    /// On the head cross-section at height y: lon°, y, radius scale.
    C(f32, f32, f32),
}

struct HairSpec {
    /// Hairline latitude (degrees) at |lon| = 0°, 60°, 95° and 180°.
    hairline: [f32; 4],
    scalp_alpha: f32,
    front: Vec<HairPt>,
    sharp: bool,
    back: Vec<HairPt>,
    /// Long strands in front of the shoulders.
    locks: bool,
    twintails: bool,
    ponytail: bool,
    bun: bool,
}

fn top_arc(r: f32, bumps: f32) -> Vec<HairPt> {
    // Right temple, over the crown, to the left temple.
    let mut v = Vec::new();
    let n = 13;
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let lon = 102.0 - 204.0 * t;
        let lat = 22.0 + 66.0 * (PI * t).sin();
        let bump = if i % 2 == 1 { bumps } else { 0.0 };
        v.push(HairPt::S(lon, lat, r + bump));
    }
    v
}

fn fringe(from: f32, to: f32, n: usize, base: f32, tip: f32, r: f32) -> Vec<HairPt> {
    // Zig-zag bangs from lon `from` to `to`: alternating roots (base lat) and tips.
    (0..=2 * n)
        .map(|i| {
            let t = i as f32 / (2 * n) as f32;
            let lon = from + (to - from) * t;
            let lat = if i % 2 == 1 { tip } else { base - 6.0 * (PI * t).sin() };
            HairPt::S(lon, lat, r + if i % 2 == 1 { 0.03 } else { 0.0 })
        })
        .collect()
}

fn hair_spec(style: HairStyle, art: AvatarStyle) -> Option<HairSpec> {
    use HairPt::*;
    let anime = art == AvatarStyle::Anime;
    let side = |sign: f32, bottom: f32, r: f32| vec![C(sign * 100.0, bottom, r), C(sign * 98.0, 0.25, r)];
    let spec = match style {
        HairStyle::Bald => return None,
        HairStyle::Buzz => HairSpec { hairline: [36.0, 24.0, 6.0, -30.0], scalp_alpha: 0.78, front: vec![], sharp: false, back: vec![], locks: false, twintails: false, ponytail: false, bun: false },
        HairStyle::Short => {
            let mut f = vec![S(-98.0, 0.0, 1.03), S(-80.0, 22.0, 1.05), S(-50.0, 33.0, 1.06), S(-20.0, 38.0, 1.07), S(8.0, 41.0, 1.07), S(32.0, 36.0, 1.06), S(62.0, 28.0, 1.05), S(86.0, 18.0, 1.04), S(98.0, 0.0, 1.03)];
            if anime {
                f = fringe(-98.0, 98.0, 6, 30.0, 14.0, 1.06);
            } else if art == AvatarStyle::Chibi {
                // Chunky rounded bangs down to the brows (they show under a topi too).
                f = fringe(-98.0, 98.0, 4, 30.0, 4.0, 1.07);
            }
            let mut a = top_arc(1.11, 0.0);
            f.append(&mut a);
            HairSpec { hairline: [34.0, 22.0, 4.0, -30.0], scalp_alpha: 1.0, front: f, sharp: anime, back: vec![], locks: false, twintails: false, ponytail: false, bun: false }
        }
        HairStyle::Spiky => {
            let mut f = fringe(-100.0, 100.0, 6, 30.0, 10.0, 1.08);
            // Spikes over the crown.
            for i in 0..=12 {
                let t = i as f32 / 12.0;
                let lon = 104.0 - 208.0 * t;
                let lat = 24.0 + 64.0 * (PI * t).sin();
                f.push(S(lon, lat, if i % 2 == 1 { 1.38 } else { 1.1 }));
            }
            HairSpec { hairline: [32.0, 20.0, 4.0, -30.0], scalp_alpha: 1.0, front: f, sharp: true, back: vec![], locks: false, twintails: false, ponytail: false, bun: false }
        }
        HairStyle::Bob | HairStyle::Twintails => {
            let mut f = side(-1.0, 0.74, 1.13);
            f.reverse();
            if anime || style == HairStyle::Twintails {
                f.extend(fringe(-86.0, 86.0, 6, 26.0, 6.0, 1.08));
            } else {
                f.extend([S(-86.0, 10.0, 1.08), S(-60.0, 15.0, 1.08), S(-30.0, 11.0, 1.08), S(0.0, 15.0, 1.09), S(30.0, 11.0, 1.08), S(60.0, 15.0, 1.08), S(86.0, 10.0, 1.08)]);
            }
            f.extend(side(1.0, 0.74, 1.13));
            f.extend(top_arc(1.13, 0.0));
            let back = vec![C(-118.0, 0.2, 1.16), C(-116.0, 0.8, 1.16), C(-110.0, 0.95, 1.12), C(110.0, 0.95, 1.12), C(116.0, 0.8, 1.16), C(118.0, 0.2, 1.16), S(150.0, 50.0, 1.12), S(-150.0, 50.0, 1.12)];
            HairSpec { hairline: [30.0, 15.0, -25.0, -45.0], scalp_alpha: 1.0, front: f, sharp: anime, back, locks: false, twintails: style == HairStyle::Twintails, ponytail: false, bun: false }
        }
        HairStyle::Long => {
            let mut f = side(-1.0, 0.95, 1.12);
            f.reverse();
            if anime {
                f.extend(fringe(-86.0, 86.0, 5, 28.0, 8.0, 1.07));
            } else {
                f.extend([S(-88.0, 16.0, 1.06), S(-55.0, 30.0, 1.06), S(-20.0, 37.0, 1.06), S(-2.0, 33.0, 1.05), S(15.0, 37.0, 1.06), S(52.0, 30.0, 1.06), S(88.0, 16.0, 1.06)]);
            }
            f.extend(side(1.0, 0.95, 1.12));
            f.extend(top_arc(1.12, 0.0));
            let back = vec![C(-118.0, 0.1, 1.18), C(-125.0, 1.2, 1.3), C(-118.0, 2.3, 1.45), C(118.0, 2.3, 1.45), C(125.0, 1.2, 1.3), C(118.0, 0.1, 1.18), S(150.0, 55.0, 1.14), S(-150.0, 55.0, 1.14)];
            HairSpec { hairline: [32.0, 18.0, -28.0, -60.0], scalp_alpha: 1.0, front: f, sharp: anime, back, locks: true, twintails: false, ponytail: false, bun: false }
        }
        HairStyle::Ponytail | HairStyle::Bun => {
            let mut f = if anime { fringe(-96.0, 96.0, 5, 32.0, 14.0, 1.06) } else { vec![S(-96.0, 4.0, 1.04), S(-70.0, 26.0, 1.05), S(-35.0, 36.0, 1.06), S(0.0, 40.0, 1.06), S(35.0, 36.0, 1.06), S(70.0, 26.0, 1.05), S(96.0, 4.0, 1.04)] };
            f.extend(top_arc(1.08, 0.0));
            HairSpec {
                hairline: [36.0, 22.0, 2.0, -35.0],
                scalp_alpha: 1.0,
                front: f,
                sharp: anime,
                back: vec![],
                locks: false,
                twintails: false,
                ponytail: style == HairStyle::Ponytail,
                bun: style == HairStyle::Bun,
            }
        }
        HairStyle::Curly => {
            let mut f = vec![];
            for i in 0..=10 {
                let t = i as f32 / 10.0;
                let lon = -104.0 + 208.0 * t;
                let lat = 14.0 + 22.0 * (PI * t).sin() + if i % 2 == 0 { -5.0 } else { 4.0 };
                f.push(S(lon, lat, 1.1 + if i % 2 == 0 { 0.06 } else { 0.0 }));
            }
            f.push(C(108.0, 0.35, 1.25));
            f.extend(top_arc(1.24, 0.09));
            f.push(C(-108.0, 0.35, 1.25));
            HairSpec { hairline: [30.0, 15.0, -8.0, -40.0], scalp_alpha: 1.0, front: f, sharp: false, back: vec![], locks: false, twintails: false, ponytail: false, bun: false }
        }
    };
    Some(spec)
}

fn hairline_at(h: &[f32; 4], lon_deg: f32) -> f32 {
    let a = lon_deg.abs();
    let (k0, k1, t) = if a < 60.0 {
        (h[0], h[1], a / 60.0)
    } else if a < 95.0 {
        (h[1], h[2], (a - 60.0) / 35.0)
    } else {
        (h[2], h[3], ((a - 95.0) / 85.0).min(1.0))
    };
    k0 + (k1 - k0) * t
}

// ------------------------------------------------------------------ renderer

/// Where and how the avatar is drawn this frame.
#[derive(Debug, Clone, Copy)]
pub struct AvatarPose {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    /// Head center (head-local origin) in output pixels.
    pub center: Vec2,
    /// Pixels per head unit (half the crown-to-chin height).
    pub radius: f32,
}

pub struct RenderOptions {
    pub placement: AvatarPlacement,
    /// Extra outline from the "Stylized outlines" effect.
    pub outlines: bool,
    pub overlays: bool,
    /// The output will be shown mirrored (overlay glyphs are drawn pre-flipped).
    pub mirror: bool,
    /// Seconds, drives idle motion (breathing, hair sway).
    pub time: f32,
}

/// Reusable buffers for rendering avatars at a fixed output size.
struct BackdropCache {
    id: String,
    /// The picture frame it was made from (GIFs change frames).
    frame: usize,
    /// Pre-flipped for a mirrored camera.
    flip: bool,
    w: u32,
    h: u32,
    blur: f32,
    dim: f32,
    data: std::sync::Arc<Vec<u8>>,
}

pub struct AvatarRenderer {
    pixmap: Option<Pixmap>,
    mask: Option<Mask>,
    /// The backdrop picture fitted to the frame, blurred and dimmed.
    backdrop: Option<BackdropCache>,
    resizer: fast_image_resize::Resizer,
}

impl Default for AvatarRenderer {
    fn default() -> Self {
        Self::new()
    }
}

struct Ctx<'a> {
    pm: &'a mut Pixmap,
    mask: &'a mut Mask,
    a: &'a Avatar,
    /// Animated arms and upper body (hand tracking on), drawn with the character.
    hands: Option<&'a AvatarHands>,
    head: Head,
    e: Expression,
    outline: f32,
    time: f32,
    skin: Rgb,
    hair: Rgb,
}

impl<'a> Ctx<'a> {
    fn fill(&mut self, path: Option<Path>, paint: &Paint, clip: bool) {
        if let Some(path) = path {
            let m = if clip { Some(&*self.mask) } else { None };
            self.pm.fill_path(&path, paint, FillRule::Winding, Transform::identity(), m);
        }
    }
    fn stroke(&mut self, path: Option<Path>, c: Rgb, a: f32, w: f32) {
        if w <= 0.05 || a <= 0.0 {
            return;
        }
        if let Some(path) = path {
            let s = Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            self.pm.stroke_path(&path, &solid(c, a), &s, Transform::identity(), None);
        }
    }
    /// Stroke clipped to the current mask.
    fn stroke_masked(&mut self, path: Option<Path>, c: Rgb, a: f32, w: f32) {
        if w <= 0.05 || a <= 0.0 {
            return;
        }
        if let Some(path) = path {
            let s = Stroke { width: w, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            self.pm.stroke_path(&path, &solid(c, a), &s, Transform::identity(), Some(&*self.mask));
        }
    }
    fn fill_outlined(&mut self, pts: &[Vec2], smooth: bool, paint: &Paint, line: Rgb) {
        let make = || if smooth { smooth_closed(pts) } else { polygon(pts) };
        self.fill(make(), paint, false);
        let w = self.outline;
        self.stroke(make(), line, 1.0, w);
    }
    fn r(&self) -> f32 {
        self.head.r
    }
}

impl AvatarRenderer {
    pub fn new() -> Self {
        Self { pixmap: None, mask: None, backdrop: None, resizer: fast_image_resize::Resizer::new() }
    }

    fn buffers(&mut self, w: u32, h: u32) -> Option<(&mut Pixmap, &mut Mask)> {
        if self.pixmap.as_ref().is_none_or(|p| p.width() != w || p.height() != h) {
            self.pixmap = Pixmap::new(w, h);
            self.mask = Mask::new(w, h);
        }
        Some((self.pixmap.as_mut()?, self.mask.as_mut()?))
    }

    /// The avatar's backdrop picture cover-fitted to `w`×`h` (BGRA), blurred and dimmed.
    /// Prepared only when the picture, its settings or the frame size change.
    /// `flip`: the output is shown mirrored, so the picture is pre-flipped to read the right
    /// way round (the avatar is mirrored like a camera; its backdrop picture never is).
    fn backdrop_image(&mut self, a: &Avatar, w: u32, h: u32, flip: bool) -> Option<std::sync::Arc<Vec<u8>>> {
        let id = a.backdrop_image.as_deref()?;
        let (blur, dim) = (a.backdrop_blur.clamp(0.0, 1.0), a.backdrop_dim.clamp(0.0, 1.0));
        // A GIF changes frames: the current one is part of the key. A still picture is only
        // loaded when the cache misses.
        let current = if crate::backgrounds::is_animated(id) { Some(crate::backgrounds::load(id)?) } else { None };
        let frame = current.as_ref().map_or(0, |f| f.data.as_ptr() as usize);
        if let Some(c) = &self.backdrop {
            if c.id == id && c.frame == frame && c.flip == flip && c.w == w && c.h == h && c.blur == blur && c.dim == dim {
                return Some(c.data.clone());
            }
        }
        let src = match current {
            Some(f) => f,
            None => crate::backgrounds::load(id)?,
        };
        let mut px = crate::backgrounds::cover(&mut self.resizer, &src, w, h, flip)?;
        if blur > 0.0 {
            blur_bgra(&mut self.resizer, &mut px, w, h, blur);
        }
        dim_bgra(&mut px, dim);
        let data = std::sync::Arc::new(px);
        self.backdrop = Some(BackdropCache { id: id.to_string(), frame, flip, w, h, blur, dim, data: data.clone() });
        Some(data)
    }

    /// Render the avatar into a `w`×`h` BGRA frame. Character placement draws the backdrop;
    /// Face placement draws over `camera` (which must be `w`×`h`). Also returns the
    /// avatar's coverage (0..255 per pixel), used as the cut-out mask for camera background
    /// effects.
    pub fn render(&mut self, a: &Avatar, pose: AvatarPose, e: Expression, opts: &RenderOptions, w: u32, h: u32, camera: Option<&Frame>) -> Option<(Frame, Vec<u8>)> {
        self.render_with_hands(a, pose, e, opts, None, w, h, camera)
    }

    /// [`render`](Self::render) with animated arms and hands: the whole arms in Character
    /// placement, the hands alone in Face placement.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with_hands(&mut self, a: &Avatar, pose: AvatarPose, e: Expression, opts: &RenderOptions, hands: Option<&AvatarHands>, w: u32, h: u32, camera: Option<&Frame>) -> Option<(Frame, Vec<u8>)> {
        let picture = if opts.placement == AvatarPlacement::Character { self.backdrop_image(a, w, h, opts.mirror) } else { None };
        let (pm, mask) = self.buffers(w, h)?;
        pm.fill(Color::TRANSPARENT);
        let shape = Shape::for_avatar(a);
        let head = Head::new(shape, &pose);
        let style_outline: f32 = match a.style {
            AvatarStyle::Realistic | AvatarStyle::Chibi => 0.0,
            AvatarStyle::Anime => 0.022,
            AvatarStyle::Cartoon => 0.034,
        };
        let outline = (if opts.outlines { style_outline.max(0.024) } else { style_outline }) * pose.radius;
        let e = resting(a, e);
        let mut cx = Ctx { pm, mask, a, hands, head, e, outline, time: opts.time, skin: Rgb::hex(&a.skin), hair: Rgb::hex(&a.hair_color) };
        draw_avatar(&mut cx, opts.placement, w, h);
        if opts.overlays {
            let up = cx.head.up();
            let r = cx.r();
            let mut pmut = cx.pm.as_mut();
            draw_expression_overlay(&mut pmut, cx.head.c, r, up, &e, opts.time, OverlayOpts { bgra: false, mirror: opts.mirror });
        }
        let backdrop = match &picture {
            Some(p) => Backdrop::Picture(p),
            None => Backdrop::Color(Rgb::hex(&a.backdrop)),
        };
        Some(compose(cx.pm, opts.placement, backdrop, pose, camera, w, h))
    }
}

/// Blend the resting face into the tracked expression.
fn resting(a: &Avatar, mut e: Expression) -> Expression {
    match a.resting {
        RestingFace::Neutral => {}
        RestingFace::Smile => e.smile = (e.smile + 0.35).min(1.0),
        RestingFace::Smirk => e.smile = (e.smile + 0.15).min(1.0),
        RestingFace::Sleepy => {
            e.blink_a = e.blink_a.max(0.35);
            e.blink_b = e.blink_b.max(0.35);
        }
    }
    e
}

/// Blur a BGRA image by `amount` (0..1; 1 = a radius of ~4% of the long side): shrink it
/// so the blur radius is a few pixels, box-blur twice, and scale back up.
fn blur_bgra(resizer: &mut fast_image_resize::Resizer, px: &mut [u8], w: u32, h: u32, amount: f32) {
    use fast_image_resize as fr;
    let radius = amount * 0.04 * w.max(h) as f32;
    if radius < 0.5 {
        return;
    }
    let k = (radius / 3.0).max(1.0);
    let (sw, sh) = (((w as f32 / k) as u32).max(2), ((h as f32 / k) as u32).max(2));
    let r = (radius / k).round().max(1.0) as usize;
    let mut small = vec![0u8; (sw * sh * 4) as usize];
    {
        let Ok(src) = fr::images::ImageRef::new(w, h, px, fr::PixelType::U8x4) else { return };
        let Ok(mut dst) = fr::images::Image::from_slice_u8(sw, sh, &mut small, fr::PixelType::U8x4) else { return };
        let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Box)).use_alpha(false);
        if resizer.resize(&src, &mut dst, &opts).is_err() {
            return;
        }
    }
    let mut tmp = Vec::new();
    for _ in 0..2 {
        super::effects::box_blur(&mut small, &mut tmp, sw as usize, sh as usize, 4, r);
    }
    let Ok(src) = fr::images::ImageRef::new(sw, sh, &small, fr::PixelType::U8x4) else { return };
    let Ok(mut dst) = fr::images::Image::from_slice_u8(w, h, px, fr::PixelType::U8x4) else { return };
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
    let _ = resizer.resize(&src, &mut dst, &opts);
}

/// Darken a BGRA image by `amount` (0..1; 1 keeps a fifth of the brightness).
fn dim_bgra(px: &mut [u8], amount: f32) {
    if amount <= 0.0 {
        return;
    }
    let k = (256.0 * (1.0 - 0.8 * amount.min(1.0))) as u32;
    for p in px.chunks_exact_mut(4) {
        for c in &mut p[..3] {
            *c = (*c as u32 * k / 256) as u8;
        }
    }
}

/// What is behind a character: a lit color gradient, or a picture (BGRA, frame-sized).
enum Backdrop<'a> {
    Color(Rgb),
    Picture(&'a [u8]),
}

/// Premultiplied RGBA layer over the backdrop or camera → BGRA frame + coverage.
fn compose(pm: &Pixmap, placement: AvatarPlacement, backdrop: Backdrop, pose: AvatarPose, camera: Option<&Frame>, w: u32, h: u32) -> (Frame, Vec<u8>) {
    let n = (w * h) as usize;
    let mut out = vec![0u8; n * 4];
    let mut cov = vec![0u8; n];
    let src = pm.data();
    let cam = camera.filter(|c| c.width == w && c.height == h && placement == AvatarPlacement::Face);
    let color = match backdrop {
        Backdrop::Color(c) => c,
        Backdrop::Picture(_) => WHITE,
    };
    let picture = match backdrop {
        Backdrop::Picture(p) if p.len() >= n * 4 => Some(p),
        _ => None,
    };
    let (top, bottom) = (color.mix(WHITE, 0.12), color.shade(0.62));
    let glow_c = pose.center + Vec2::new(0.0, pose.radius * 0.6);
    let glow_r2 = (pose.radius * 3.2).powi(2);
    for y in 0..h as usize {
        let t = y as f32 / h.max(1) as f32;
        let row_bg = top.mix(bottom, t);
        for x in 0..w as usize {
            let i = y * w as usize + x;
            let (sr, sg, sb, sa) = (src[i * 4] as u32, src[i * 4 + 1] as u32, src[i * 4 + 2] as u32, src[i * 4 + 3] as u32);
            let (br, bg, bb) = match (cam, picture) {
                (Some(c), _) => (c.data[i * 4 + 2] as u32, c.data[i * 4 + 1] as u32, c.data[i * 4] as u32),
                (None, Some(p)) => (p[i * 4 + 2] as u32, p[i * 4 + 1] as u32, p[i * 4] as u32),
                (None, None) => {
                    let d2 = (x as f32 - glow_c.x).powi(2) + (y as f32 - glow_c.y).powi(2);
                    let g = (1.0 - d2 / glow_r2).max(0.0) * 0.18;
                    let c = row_bg.mix(WHITE, g);
                    ((c.0 * 255.0) as u32, (c.1 * 255.0) as u32, (c.2 * 255.0) as u32)
                }
            };
            let ia = 255 - sa;
            out[i * 4] = (sb + bb * ia / 255).min(255) as u8;
            out[i * 4 + 1] = (sg + bg * ia / 255).min(255) as u8;
            out[i * 4 + 2] = (sr + br * ia / 255).min(255) as u8;
            out[i * 4 + 3] = 255;
            cov[i] = sa as u8;
        }
    }
    (Frame::new(w, h, out), cov)
}

fn draw_avatar(cx: &mut Ctx, placement: AvatarPlacement, w: u32, h: u32) {
    let spec = hair_spec(cx.a.hair, cx.a.style);
    // Behind everything: long hair, tails, ponytail, bun.
    if let Some(s) = &spec {
        draw_back_hair(cx, s);
    }
    let arms = posed_arms(cx, placement);
    if placement == AvatarPlacement::Character {
        draw_body(cx, w, h);
    } else {
        draw_neck(cx, true);
    }
    // Arms over the torso; a forearm and hand in front of the face come after the head.
    for sk in &arms {
        draw_arm(cx, sk, false);
    }
    draw_ears(cx);
    draw_head(cx);
    if let Some(s) = &spec {
        draw_scalp(cx, s);
    }
    draw_face(cx);
    if let Some(s) = &spec {
        draw_front_hair(cx, s);
        if s.locks {
            draw_locks(cx);
        }
    }
    draw_headwear(cx);
    draw_glasses(cx);
    for sk in &arms {
        draw_arm(cx, sk, true);
    }
}

// ---------------------------------------------------------------- body

fn draw_neck(cx: &mut Ctx, fade: bool) {
    let r = cx.r();
    let (nw, len) = match cx.a.species {
        Species::Robot => (0.2, 0.55),
        Species::Bear | Species::Cat => (0.34, 0.45),
        _ if cx.a.style == AvatarStyle::Chibi => (0.28, 0.3),
        _ => (if cx.a.build == Build::Masculine { 0.31 } else { 0.27 }, 0.55),
    };
    let top_l = cx.head.proj(Vec3::new(-nw, 0.62, -0.1));
    let top_r = cx.head.proj(Vec3::new(nw, 0.62, -0.1));
    // The neck base follows the head less than the head itself (it stays on the body).
    let base = cx.head.c + Vec2::new(0.0, r * (1.0 + len));
    let base_l = base + Vec2::new(-nw * r * 1.15, 0.0);
    let base_r = base + Vec2::new(nw * r * 1.15, 0.0);
    let pts = [top_l, top_r, base_r + Vec2::new(0.0, r * 0.1), base_l + Vec2::new(0.0, r * 0.1)];
    let skin = cx.skin;
    let shadow = if cx.a.species == Species::Robot { skin.shade(0.55) } else { skin.shade(0.68) };
    let paint = if fade {
        linear(top_l.mid(top_r), base, &[(0.0, shadow, 1.0), (0.5, skin.shade(0.85), 1.0), (1.0, skin.shade(0.85), 0.0)])
    } else {
        linear(top_l.mid(top_r), base, &[(0.0, shadow, 1.0), (0.6, skin.shade(0.88), 1.0)])
    };
    cx.fill(polygon(&pts), &paint, false);
    if cx.a.species == Species::Robot {
        for k in 1..4 {
            let t = k as f32 / 4.0;
            let a = top_l.lerp(base_l, t);
            let b = top_r.lerp(base_r, t);
            cx.stroke(polygon(&[a, b]), skin.shade(0.45), 0.8, r * 0.02);
        }
    }
}

/// Torso proportions in head units: how far below the head center the shoulder line sits, and
/// the shoulders' half width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyMetrics {
    pub shoulder_y: f32,
    pub shoulder_w: f32,
}

pub fn body_metrics(a: &Avatar) -> BodyMetrics {
    let chibi = a.style == AvatarStyle::Chibi;
    // Chibi: a big head on a small body, shoulders right under the chin.
    let w = match (a.species, a.build) {
        (Species::Robot, _) => 1.5,
        (Species::Bear, _) => 1.65,
        (_, Build::Masculine) => 1.6,
        (_, Build::Feminine) => 1.32,
        _ => 1.45,
    };
    BodyMetrics { shoulder_y: if chibi { 1.28 } else { 1.5 }, shoulder_w: w * if chibi { 0.88 } else { 1.0 } }
}

/// Where the torso is drawn this frame (pixels).
#[derive(Debug, Clone, Copy)]
struct Torso {
    /// Middle of the shoulder line.
    base: Vec2,
    lean: f32,
    /// Sideways shift of the chest when the body turns.
    yaw_shift: f32,
    shoulder_w: f32,
}

impl Torso {
    fn rot(&self, v: Vec2) -> Vec2 {
        self.base + v.rotate(self.lean)
    }
}

fn torso(cx: &Ctx) -> Torso {
    let r = cx.r();
    let m = body_metrics(cx.a);
    let breathe = (cx.time * 1.6).sin() * 0.012 * r;
    // The torso follows the head sideways but less, and leans and turns a little with it
    // (or as the body estimate says, when the arms are animated).
    let (lean, yaw_shift) = match cx.hands {
        Some(h) => (h.body.lean, h.body.twist.sin() * 0.9 * r),
        None => (cx.head.m[1][0].atan2(cx.head.m[0][0]) * 0.3, cx.head.m[0][2] * 0.25 * r),
    };
    Torso { base: cx.head.c + Vec2::new(0.0, r * m.shoulder_y + breathe), lean, yaw_shift, shoulder_w: m.shoulder_w * r }
}

fn draw_body(cx: &mut Ctx, _w: u32, h: u32) {
    let r = cx.r();
    let a = cx.a;
    let t = torso(cx);
    let (base, lean, yaw_shift, shoulder_w) = (t.base, t.lean, t.yaw_shift, t.shoulder_w);
    let bottom = (h as f32).max(base.y + 2.5 * r) + r;
    let rot = |v: Vec2| base + v.rotate(lean);
    let torso = [
        rot(Vec2::new(-shoulder_w * 1.25, bottom - base.y)),
        rot(Vec2::new(-shoulder_w * 1.12, r * 0.55)),
        rot(Vec2::new(-shoulder_w * 0.92, r * 0.16)),
        rot(Vec2::new(-shoulder_w * 0.45, r * 0.02)),
        rot(Vec2::new(yaw_shift, -r * 0.02)),
        rot(Vec2::new(shoulder_w * 0.45, r * 0.02)),
        rot(Vec2::new(shoulder_w * 0.92, r * 0.16)),
        rot(Vec2::new(shoulder_w * 1.12, r * 0.55)),
        rot(Vec2::new(shoulder_w * 1.25, bottom - base.y)),
    ];
    let cloth = Rgb::hex(&a.outfit_color);
    let line = INK;
    let n = |x: f32, y: f32| rot(Vec2::new(x * r + yaw_shift * (1.0 - y.abs().min(1.0)), y * r));
    if a.scarf != Scarf::None {
        draw_scarf(cx, &n, bottom - base.y, true);
    }
    if a.outfit == Outfit::Hoodie {
        // Hood behind the neck.
        let hood = [rot(Vec2::new(-r * 0.62, r * 0.12)), rot(Vec2::new(-r * 0.5, -r * 0.3)), rot(Vec2::new(0.0, -r * 0.42)), rot(Vec2::new(r * 0.5, -r * 0.3)), rot(Vec2::new(r * 0.62, r * 0.12))];
        let paint = solid(cloth.shade(0.72), 1.0);
        cx.fill_outlined(&hood, true, &paint, line);
    }
    draw_neck(cx, false);
    let paint = linear(base, base + Vec2::new(0.0, r * 2.2), &[(0.0, cloth.mix(WHITE, 0.08), 1.0), (1.0, cloth.shade(0.7), 1.0)]);
    let torso_path = || {
        let mut pts = torso.to_vec();
        pts.push(rot(Vec2::new(0.0, bottom - base.y + r)));
        smooth_closed(&pts)
    };
    cx.fill(torso_path(), &paint, false);
    if cx.outline > 0.0 {
        cx.stroke(smooth_open(&torso), line, 1.0, cx.outline);
    }
    // Shoulder shading for depth, kept inside the clothes (on a light backdrop it would
    // otherwise show as a dark smudge beside the shoulders).
    if matches!(a.style, AvatarStyle::Realistic | AvatarStyle::Chibi) {
        cx.mask.clear();
        if let Some(path) = torso_path() {
            cx.mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
        }
        for s in [-1.0f32, 1.0] {
            let sh = rot(Vec2::new(s * shoulder_w * 1.05, r * 0.9));
            let paint = radial(sh, r * 0.9, &[(0.0, cloth.shade(0.55), 0.45), (1.0, cloth.shade(0.55), 0.0)]);
            cx.fill(PathBuilder::from_circle(sh.x, sh.y, r * 0.9), &paint, true);
        }
    }
    let skin = cx.skin;
    match (a.species, a.outfit) {
        (Species::Robot, _) => {
            // Chest panel with a glowing core.
            let core = n(0.0, 0.75);
            let glow = Rgb::hex(&a.eye_color);
            cx.stroke(smooth_closed(&[n(-0.6, 0.35), n(0.6, 0.35), n(0.55, 1.2), n(-0.55, 1.2)]), cloth.shade(0.5), 0.9, r * 0.025);
            let paint = radial(core, r * 0.35, &[(0.0, WHITE, 1.0), (0.35, glow, 1.0), (1.0, glow, 0.0)]);
            cx.fill(PathBuilder::from_circle(core.x, core.y, r * 0.35), &paint, false);
        }
        (_, Outfit::Tee) => {
            let pts = [n(-0.42, 0.0), n(0.0, 0.32), n(0.42, 0.0)];
            cx.fill(smooth_closed(&[n(-0.42, -0.02), n(0.0, 0.3), n(0.42, -0.02), n(0.0, -0.05)]), &solid(skin.shade(0.85), 1.0), false);
            cx.stroke(smooth_open(&pts), cloth.shade(0.75), 1.0, r * 0.06);
        }
        (_, Outfit::Hoodie) => {
            cx.fill(smooth_closed(&[n(-0.35, -0.02), n(0.0, 0.22), n(0.35, -0.02), n(0.0, -0.05)]), &solid(skin.shade(0.82), 1.0), false);
            cx.stroke(smooth_open(&[n(-0.5, -0.05), n(0.0, 0.3), n(0.5, -0.05)]), cloth.shade(0.62), 1.0, r * 0.12);
            for s in [-1.0, 1.0] {
                cx.stroke(polygon(&[n(s * 0.16, 0.24), n(s * 0.2, 0.85)]), WHITE.shade(0.92), 1.0, r * 0.025);
                cx.fill(PathBuilder::from_circle(n(s * 0.2, 0.88).x, n(s * 0.2, 0.88).y, r * 0.03), &solid(WHITE.shade(0.92), 1.0), false);
            }
        }
        (_, Outfit::Suit) => {
            let shirt = WHITE.shade(0.95);
            cx.fill(polygon(&[n(-0.3, -0.02), n(0.3, -0.02), n(0.0, 1.1)]), &solid(shirt, 1.0), false);
            let tie = Rgb::hex(&a.accessory_color).mix(Rgb(0.6, 0.1, 0.15), 0.6);
            cx.fill(polygon(&[n(-0.06, 0.06), n(0.06, 0.06), n(0.1, 0.9), n(0.0, 1.05), n(-0.1, 0.9)]), &solid(tie, 1.0), false);
            for s in [-1.0f32, 1.0] {
                let lapel = [n(s * 0.3, -0.02), n(s * 0.04, 1.1), n(s * 0.55, 0.5), n(s * 0.62, 0.05)];
                cx.fill_outlined(&lapel, false, &solid(cloth.shade(0.82), 1.0), cloth.shade(0.5));
            }
        }
        (_, Outfit::Sweater) => {
            let collar = [n(-0.34, -0.14), n(0.34, -0.14), n(0.4, 0.14), n(-0.4, 0.14)];
            cx.fill_outlined(&collar, true, &solid(cloth.shade(0.88), 1.0), cloth.shade(0.55));
            for k in -3..=3 {
                let x = k as f32 * 0.1;
                cx.stroke(polygon(&[n(x, -0.1), n(x, 0.1)]), cloth.shade(0.7), 0.7, r * 0.015);
            }
        }
        (_, Outfit::Dress) => {
            cx.fill(smooth_closed(&[n(-0.9, 0.12), n(0.0, -0.06), n(0.9, 0.12), n(0.7, 0.6), n(0.0, 0.75), n(-0.7, 0.6)]), &solid(skin.shade(0.9), 1.0), false);
            let neckline = [n(-0.75, 0.55), n(-0.35, 0.72), n(0.0, 0.62), n(0.35, 0.72), n(0.75, 0.55)];
            cx.stroke(smooth_open(&neckline), cloth.shade(0.8), 1.0, r * 0.05);
            for s in [-1.0, 1.0] {
                cx.stroke(polygon(&[n(s * 0.55, 0.6), n(s * 0.62, 0.08)]), cloth, 1.0, r * 0.06);
            }
            if a.earrings {
                let pendant = n(0.0, 0.48);
                cx.fill(PathBuilder::from_circle(pendant.x, pendant.y, r * 0.05), &solid(Rgb(0.95, 0.8, 0.35), 1.0), false);
            }
        }
        (_, Outfit::Daura) => {
            // Overlapping front panel: a soft fold line down the chest.
            let edge = [n(0.04, 0.2), n(0.07, 1.0), n(0.08, 2.4)];
            cx.fill(polygon(&[n(0.04, 0.2), n(0.2, 0.2), n(0.24, 2.4), n(0.08, 2.4)]), &solid(cloth.shade(0.94), 1.0), false);
            cx.stroke(smooth_open(&edge), cloth.shade(0.62), 1.0, r * 0.018);
            // Band collar: two rounded halves meeting at the throat.
            for s in [-1.0f32, 1.0] {
                let collar = [n(s * 0.02, 0.08), n(s * 0.2, -0.02), n(s * 0.38, -0.1), n(s * 0.45, 0.02), n(s * 0.25, 0.15), n(s * 0.04, 0.24)];
                cx.fill(smooth_closed(&collar), &solid(cloth.mix(WHITE, 0.05), 1.0), false);
                cx.stroke(smooth_closed(&collar), cloth.shade(0.6), 1.0, r * 0.014);
            }
            // Ties at the chest.
            for y in [0.55f32, 0.95] {
                let k = n(0.07, y);
                for d in [-1.0f32, 1.0] {
                    let tail = [k, n(0.07 + d * 0.08, y + 0.05), n(0.07 + d * 0.05, y + 0.14)];
                    cx.stroke(smooth_open(&tail), cloth.shade(0.55), 1.0, r * 0.014);
                }
            }
        }
        (_, Outfit::Jacket) => {
            let inner = if cloth.lum() > 0.6 { Rgb(0.15, 0.15, 0.18) } else { WHITE.shade(0.95) };
            cx.fill(polygon(&[n(-0.42, -0.02), n(0.42, -0.02), n(0.3, 1.6), n(-0.3, 1.6)]), &solid(inner, 1.0), false);
            cx.stroke(smooth_open(&[n(-0.38, 0.0), n(0.0, 0.2), n(0.38, 0.0)]), inner.shade(0.8), 1.0, r * 0.04);
            for s in [-1.0f32, 1.0] {
                let flap = [n(s * 0.42, -0.04), n(s * 0.2, 1.6), n(s * 0.7, 1.6), n(s * 0.75, 0.1)];
                cx.fill_outlined(&flap, false, &solid(cloth.shade(0.9), 1.0), cloth.shade(0.5));
                let collar = [n(s * 0.42, -0.04), n(s * 0.62, -0.12), n(s * 0.52, 0.45)];
                cx.fill_outlined(&collar, false, &solid(cloth.shade(0.75), 1.0), cloth.shade(0.45));
            }
        }
    }
    if a.scarf != Scarf::None {
        draw_scarf(cx, &n, bottom - base.y, false);
    }
}

/// Woven Dhaka colors.
const DHAKA: [Rgb; 6] = [Rgb(0.78, 0.1, 0.16), Rgb(0.08, 0.08, 0.1), Rgb(0.97, 0.94, 0.86), Rgb(0.14, 0.45, 0.24), Rgb(0.96, 0.6, 0.1), Rgb(0.15, 0.3, 0.62)];

/// A scarf around the neck: the part behind the neck (`back`) or the two ends hanging down
/// the front. `n` maps body coordinates (head radii from the shoulder line) to pixels.
fn draw_scarf(cx: &mut Ctx, n: &dyn Fn(f32, f32) -> Vec2, len: f32, back: bool) {
    let a = cx.a;
    let r = cx.r();
    let col = Rgb::hex(&a.scarf_color);
    let base = match a.scarf {
        Scarf::Plaid => col.mix(Rgb(0.97, 0.93, 0.86), 0.8),
        _ => col,
    };
    let edge = col.shade(0.55);
    if back {
        // Only a sliver shows between the neck and the shoulders.
        let pts = [n(-0.6, 0.1), n(-0.46, -0.14), n(-0.2, -0.22), n(0.2, -0.22), n(0.46, -0.14), n(0.6, 0.1)];
        cx.fill(smooth_closed(&pts), &solid(base.mix(col, 0.45).shade(0.72), 1.0), false);
        return;
    }
    let bottom = len / r + 0.5;
    for s in [-1.0f32, 1.0] {
        // Quad corners: top outer, top inner, bottom inner, bottom outer.
        let q = [n(s * 0.76, 0.02), n(s * 0.27, -0.16), n(s * 0.3, bottom), n(s * 0.84, bottom)];
        let at = |u: f32, v: f32| q[0].lerp(q[1], u).lerp(q[3].lerp(q[2], u), v);
        // The top comes over the shoulder from behind the neck, slightly rounded.
        let outline: Vec<Vec2> = [(0.0, 0.0), (0.3, -0.012), (0.6, -0.016), (0.85, -0.01), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].iter().map(|&(u, v)| at(u, v)).collect();
        cx.fill(polygon(&outline), &solid(base, 1.0), false);
        cx.mask.clear();
        if let Some(path) = polygon(&outline) {
            cx.mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
        }
        let quad = |u0: f32, u1: f32, v0: f32, v1: f32| polygon(&[at(u0, v0), at(u1, v0), at(u1, v1), at(u0, v1)]);
        let length = (bottom + 0.1).max(0.5);
        match a.scarf {
            Scarf::Plaid => {
                // Checks: wide and thin bands both ways; where they cross the color deepens.
                let period = 0.32 / length;
                let mut v = -0.05;
                while v < 1.05 {
                    cx.fill(quad(-0.1, 1.1, v, v + period * 0.38), &solid(col, 0.55), true);
                    cx.fill(quad(-0.1, 1.1, v + period * 0.62, v + period * 0.68), &solid(col.shade(0.6), 0.8), true);
                    cx.fill(quad(-0.1, 1.1, v + period * 0.82, v + period * 0.86), &solid(WHITE, 0.6), true);
                    v += period;
                }
                for (u0, u1, c, al) in [(0.06, 0.26, col, 0.55), (0.42, 0.46, col.shade(0.6), 0.8), (0.6, 0.8, col, 0.55), (0.9, 0.93, WHITE, 0.6)] {
                    cx.fill(quad(u0, u1, -0.1, 1.1), &solid(c, al), true);
                }
            }
            Scarf::Dhaka => {
                let rows = (length / 0.2).ceil() as usize;
                for row in 0..rows {
                    let v = (row as f32 + 0.5) / rows as f32;
                    cx.fill(quad(-0.1, 1.1, v + 0.42 / rows as f32, v + 0.5 / rows as f32), &solid(DHAKA[(row + 2) % 6], 0.9), true);
                    for k in 0..3 {
                        let u = (k as f32 + 0.5 + if row % 2 == 1 { 0.5 } else { 0.0 }) / 3.0;
                        let c = at(u, v);
                        let (du, dv) = (at(u + 0.12, v) - c, at(u, v + 0.3 / rows as f32) - c);
                        let diamond = [c + du, c + dv, c - du, c - dv];
                        cx.fill(polygon(&diamond), &solid(DHAKA[(row * 3 + k) % 6], 1.0), true);
                        let inner = [c + du * 0.45, c + dv * 0.45, c - du * 0.45, c - dv * 0.45];
                        cx.fill(polygon(&inner), &solid(DHAKA[(row * 3 + k + 2) % 6], 1.0), true);
                    }
                }
            }
            _ => {
                // A soft fold down the middle.
                cx.fill(quad(0.45, 0.6, -0.1, 1.1), &solid(col.shade(0.85), 0.6), true);
            }
        }
        cx.stroke(polygon(&outline), edge, 0.8, r * 0.012);
    }
}

// ---------------------------------------------------------------- arms and hands

/// Perspective scale of a body-space point (the head's projection).
fn persp(cx: &Ctx, v: Vec3) -> f32 {
    cx.head.f / (cx.head.f - v.z).max(0.5)
}

/// Body space (head units around the head center, x right, y down, z toward the viewer) →
/// pixels.
fn body_px(cx: &Ctx, v: Vec3) -> Vec2 {
    cx.head.proj_view(v)
}

/// Pixels at depth `z` → body space.
fn unproject(cx: &Ctx, px: Vec2, z: f32) -> Vec3 {
    let v = (px - cx.head.c) * (1.0 / (cx.head.r * persp(cx, Vec3::new(0.0, 0.0, z))));
    Vec3::new(v.x, v.y, z)
}

/// The arms posed for this frame: none without hand tracking; in Face placement only the
/// hands that are tracked.
fn posed_arms(cx: &Ctx, placement: AvatarPlacement) -> Vec<ArmSkeleton> {
    let Some(h) = cx.hands else { return vec![] };
    let t = torso(cx);
    let r = cx.r();
    let m = body_metrics(cx.a);
    let face = placement == AvatarPlacement::Face;
    let mut out = Vec::with_capacity(2);
    for side in Side::BOTH {
        let arm = &h.arms[side.index()];
        if arm.hand_only != face || (arm.hand_only && arm.weight < 0.3) {
            continue;
        }
        // The shoulder joint sits on the drawn torso (lean, turn, breathing), moved by the
        // body estimate (shrugs, reaching).
        let rest = h.rig.shoulder(side);
        let on_torso = t.rot(Vec2::new(rest.x * r + t.yaw_shift * 0.7, (rest.y - m.shoulder_y) * r));
        let shoulder = unproject(cx, on_torso, rest.z) + h.body.shoulder_offset[side.index()];
        out.push(pose_arm(&h.rig, shoulder, arm, h.body.elbow_hint[side.index()]));
    }
    out
}

/// A tapered capsule from `a` (radius `ra`) to `b` (radius `rb`), in pixels.
fn capsule(a: Vec2, b: Vec2, ra: f32, rb: f32) -> Vec<Vec2> {
    let d = b - a;
    let dir = if d.len() > 1e-3 { d.norm() } else { Vec2::new(0.0, 1.0) };
    let n = dir.perp();
    let mut pts = Vec::with_capacity(26);
    for i in 0..=12 {
        let t = i as f32 / 12.0 * PI;
        pts.push(b + (n * t.cos() + dir * t.sin()) * rb);
    }
    for i in 0..=12 {
        let t = i as f32 / 12.0 * PI;
        pts.push(a - (n * t.cos() + dir * t.sin()) * ra);
    }
    pts
}

/// The thin rim drawn around arm and hand shapes: ink in outlined styles, a soft darker edge
/// otherwise (so an arm reads against clothes of the same color).
fn rim(cx: &Ctx, col: Rgb) -> (Rgb, f32) {
    if cx.outline > 0.0 {
        (INK, cx.outline)
    } else {
        (col.shade(0.62), cx.r() * 0.011)
    }
}

/// Shading across a limb from `a` to `b`: lit from the upper left; soft in 3D styles, a cel
/// band in drawn ones.
fn limb_paint(cx: &Ctx, a: Vec2, b: Vec2, rad: f32, col: Rgb) -> Paint<'static> {
    let mut n = (b - a).norm().perp();
    if n.x + n.y > 0.0 {
        n = n * -1.0;
    }
    let mid = a.mid(b);
    match cx.a.style {
        AvatarStyle::Realistic | AvatarStyle::Chibi => linear(mid + n * rad, mid - n * rad, &[(0.0, col.mix(WHITE, 0.12), 1.0), (0.45, col, 1.0), (1.0, col.shade(0.7), 1.0)]),
        _ => linear(mid + n * rad, mid - n * rad, &[(0.0, col, 1.0), (0.6, col, 1.0), (0.61, col.shade(0.82), 1.0), (1.0, col.shade(0.82), 1.0)]),
    }
}

/// A chain of capsules through `joints` (body space) with a radius per joint (head units):
/// rim first, then the fill, so joints show no seams.
fn draw_chain(cx: &mut Ctx, joints: &[Vec3], radii: &[f32], col: Rgb) {
    let r = cx.r();
    let segs: Vec<(Vec2, Vec2, f32, f32)> = joints
        .windows(2)
        .zip(radii.windows(2))
        .map(|(j, k)| (body_px(cx, j[0]), body_px(cx, j[1]), k[0] * r * persp(cx, j[0]), k[1] * r * persp(cx, j[1])))
        .collect();
    let (rc, rw) = rim(cx, col);
    for &(a, b, ra, rb) in &segs {
        cx.stroke(polygon(&capsule(a, b, ra, rb)), rc, 1.0, rw * 2.0);
    }
    for &(a, b, ra, rb) in &segs {
        let paint = limb_paint(cx, a, b, ra.max(rb), col);
        cx.fill(polygon(&capsule(a, b, ra, rb)), &paint, false);
    }
}

fn lerp3(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a + (b - a) * t
}

/// One arm. The upper arm belongs to the torso pass; the forearm and hand go in the pass
/// (behind or in front of the head) their depth asks for.
fn draw_arm(cx: &mut Ctx, sk: &ArmSkeleton, front_pass: bool) {
    let Some(h) = cx.hands else { return };
    let rig = h.rig;
    let skin = cx.skin;
    let robot = rig.kind == HandKind::Robot;
    let cloth = if robot { skin } else { Rgb::hex(&cx.a.outfit_color) };
    let hand_front = sk.wrist.z > 0.0;
    if !sk.hand_only && !front_pass {
        let (s, e) = (sk.shoulder, sk.elbow);
        match (rig.sleeve, robot) {
            (Sleeve::Long, _) | (_, true) => draw_chain(cx, &[s, e], &[rig.upper_r, rig.upper_r * 0.86], cloth),
            (Sleeve::Short, _) => {
                draw_chain(cx, &[s, e], &[rig.upper_r * 0.92, rig.upper_r * 0.8], skin);
                draw_chain(cx, &[s, lerp3(s, e, 0.45)], &[rig.upper_r * 1.1, rig.upper_r * 1.04], cloth);
            }
            (Sleeve::Bare, _) => draw_chain(cx, &[s, e], &[rig.upper_r * 0.9, rig.upper_r * 0.78], skin),
        }
    }
    if hand_front != front_pass {
        return;
    }
    if !sk.hand_only {
        let (e, w) = (sk.elbow, sk.wrist);
        if robot {
            draw_chain(cx, &[e, w], &[rig.fore_r, rig.wrist_r], skin);
            for (j, k) in [(e, rig.fore_r * 0.95), (w, rig.wrist_r * 0.9)] {
                let (c, rad) = (body_px(cx, j), k * cx.r() * persp(cx, j));
                cx.fill(PathBuilder::from_circle(c.x, c.y, rad), &solid(skin.shade(0.55), 1.0), false);
            }
        } else if rig.sleeve == Sleeve::Long {
            draw_chain(cx, &[lerp3(e, w, 0.7), w], &[rig.wrist_r * 0.9, rig.wrist_r * 0.85], skin);
            draw_chain(cx, &[e, lerp3(e, w, 0.88)], &[rig.fore_r, rig.wrist_r * 1.2], cloth);
            draw_chain(cx, &[lerp3(e, w, 0.8), lerp3(e, w, 0.88)], &[rig.wrist_r * 1.22, rig.wrist_r * 1.22], cloth.shade(0.84));
        } else {
            draw_chain(cx, &[e, w], &[rig.fore_r, rig.wrist_r], skin);
        }
    }
    draw_hand(cx, sk, rig.kind, rig.finger_w);
}

/// The hand: palm, thumb and fingers drawn back to front, with nails, paw pads or robot
/// joints.
fn draw_hand(cx: &mut Ctx, sk: &ArmSkeleton, kind: HandKind, finger_w: f32) {
    let skin = cx.skin;
    let r = cx.r();
    let palm_toward = sk.palm.volar.z;
    let palm_side = skin.mix(Rgb(1.0, 0.8, 0.76), 0.16);
    let palm_col = if palm_toward > 0.0 && kind != HandKind::Robot { palm_side } else { skin };
    let thumb_r = THUMB_RADIUS * finger_w.max(0.9) * sk.scale;
    let thumb_radii = [thumb_r * 1.35, thumb_r * 1.08, thumb_r * 0.95, thumb_r * 0.84];
    let finger_radii = |f: usize| {
        let k = FINGER_RADII[f] * finger_w * sk.scale;
        [k, k * 0.93, k * 0.86, k * 0.8]
    };
    let mean_z = |pts: &[Vec3]| pts.iter().map(|p| p.z).sum::<f32>() / pts.len().max(1) as f32;
    // 0 = palm, 1 = thumb, 2.. = fingers. Digits get a small bias so a flat hand draws them
    // over the palm consistently.
    let mut parts: Vec<(f32, usize)> = vec![(mean_z(&sk.palm_outline), 0), (mean_z(&sk.thumb[1..]) + 0.03, 1)];
    for f in 0..4 {
        parts.push((mean_z(&sk.fingers[f]) + 0.03, 2 + f));
    }
    parts.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, part) in parts {
        match part {
            0 => {
                // The palm is a slab, not a sheet: the hull of its front and back outlines
                // keeps it solid when seen edge-on (a side-on fist or pointing hand).
                let half = sk.palm.volar * (0.085 * sk.scale);
                let slab: Vec<Vec2> = sk.palm_outline.iter().flat_map(|p| [body_px(cx, *p + half), body_px(cx, *p - half)]).collect();
                let pts = convex_hull(slab);
                let (rc, rw) = rim(cx, palm_col);
                cx.stroke(smooth_closed(&pts), rc, 1.0, rw * 2.0);
                let c = centroid(&pts);
                let rad = pts.iter().map(|p| p.dist(c)).fold(0.0, f32::max);
                let paint = radial(c + Vec2::new(-rad * 0.25, -rad * 0.3), rad * 1.4, &[(0.0, palm_col.mix(WHITE, 0.1), 1.0), (0.6, palm_col, 1.0), (1.0, palm_col.shade(0.8), 1.0)]);
                cx.fill(smooth_closed(&pts), &paint, false);
                if kind == HandKind::Paw && palm_toward > 0.25 {
                    let pad = body_px(cx, sk.wrist + sk.palm.at(Vec3::new(0.0, 0.42, 0.06) * sk.scale));
                    let pr = 0.21 * sk.scale * r * persp(cx, sk.wrist);
                    cx.fill(PathBuilder::from_circle(pad.x, pad.y, pr), &solid(paw_pad(cx), 1.0), false);
                }
                if kind == HandKind::Robot {
                    let inner: Vec<Vec2> = pts.iter().map(|p| c.lerp(*p, 0.62)).collect();
                    cx.stroke(polygon(&inner), skin.shade(0.55), 0.9, r * 0.012);
                }
            }
            1 => draw_digit(cx, sk, &sk.thumb, &thumb_radii, kind, true),
            f => draw_digit(cx, sk, &sk.fingers[f - 2], &finger_radii(f - 2), kind, false),
        }
    }
}

fn paw_pad(cx: &Ctx) -> Rgb {
    if cx.a.species == Species::Bear {
        cx.skin.shade(0.45)
    } else {
        Rgb(0.93, 0.6, 0.66)
    }
}

/// One finger (or the thumb) with its nail, pad or joints.
fn draw_digit(cx: &mut Ctx, sk: &ArmSkeleton, joints: &[Vec3; 4], radii: &[f32; 4], kind: HandKind, thumb: bool) {
    let skin = cx.skin;
    draw_chain(cx, joints, radii, skin);
    let r = cx.r();
    let (j2, tip) = (joints[2], joints[3]);
    let d = tip - j2;
    let len = d.len();
    if len < 1e-4 {
        return;
    }
    let d = d * (1.0 / len);
    // Out of the back of the digit: away from the palm (the thumb's back faces across).
    let back = if thumb { sk.palm.at(Vec3::new(0.6, 0.0, -0.8)) } else { sk.palm.volar * -1.0 };
    let back = (back - d * back.dot(d)).norm();
    match kind {
        HandKind::Human | HandKind::Alien if back.z > 0.3 => {
            let rad = radii[3];
            let c3 = tip - d * (0.4 * len) + back * (rad * 0.55);
            let c = body_px(cx, c3);
            let k = r * persp(cx, c3);
            let along = body_px(cx, c3 + d * (0.32 * len)) - c;
            let across = along.perp().norm() * (rad * 0.62 * k);
            let pts: Vec<Vec2> = (0..16).map(|i| {
                let t = i as f32 / 16.0 * 2.0 * PI;
                c + along * t.cos() + across * t.sin()
            })
            .collect();
            let a = 0.75 * smoothstep(0.3, 0.6, back.z);
            cx.fill(smooth_closed(&pts), &solid(skin.mix(WHITE, 0.4), a), false);
        }
        HandKind::Paw if back.z < -0.25 => {
            // Toe beans on the palm side.
            let c3 = tip - d * (0.25 * len) - back * (radii[3] * 0.5);
            let c = body_px(cx, c3);
            let pr = radii[3] * 0.55 * r * persp(cx, c3);
            let pad = paw_pad(cx);
            cx.fill(PathBuilder::from_circle(c.x, c.y, pr), &solid(pad, 1.0), false);
        }
        HandKind::Robot => {
            for (j, k) in [(joints[1], radii[1]), (joints[2], radii[2])] {
                let (c, rad) = (body_px(cx, j), k * 0.72 * r * persp(cx, j));
                cx.fill(PathBuilder::from_circle(c.x, c.y, rad), &solid(skin.shade(0.55), 1.0), false);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- head

fn draw_ears(cx: &mut Ctx) {
    let a = cx.a;
    let r = cx.r();
    let skin = cx.skin;
    match a.species {
        Species::Cat | Species::Fox => {
            for s in [-1.0f32, 1.0] {
                let base_a = cx.head.shape.sphere_point(s * 20.0f32.to_radians(), 62.0f32.to_radians(), 1.0);
                let base_b = cx.head.shape.sphere_point(s * 62.0f32.to_radians(), 34.0f32.to_radians(), 1.0);
                let tip_h = if a.species == Species::Fox { 0.95 } else { 0.62 };
                let tip = cx.head.shape.sphere_point(s * 46.0f32.to_radians(), 70.0f32.to_radians(), 1.0) + Vec3::new(s * 0.12, -tip_h, -0.1);
                let pts = [cx.head.proj(base_a), cx.head.proj(tip), cx.head.proj(base_b)];
                cx.fill_outlined(&pts, false, &solid(skin.shade(0.92), 1.0), INK);
                let inner = [pts[0].lerp(pts[2], 0.25), pts[1].lerp(pts[0].mid(pts[2]), 0.25), pts[2].lerp(pts[0], 0.25)];
                let ic = if a.species == Species::Fox { Rgb(0.98, 0.93, 0.88) } else { Rgb(0.98, 0.7, 0.75) };
                cx.fill(polygon(&inner), &solid(ic, 1.0), false);
            }
        }
        Species::Bear => {
            for s in [-1.0f32, 1.0] {
                let c = cx.head.proj(cx.head.shape.sphere_point(s * 52.0f32.to_radians(), 55.0f32.to_radians(), 1.05));
                let paint = solid(skin, 1.0);
                cx.fill_outlined(&circle(c, r * 0.3), true, &paint, INK);
                cx.fill(smooth_closed(&circle(c, r * 0.17)), &solid(skin.mix(Rgb(0.95, 0.8, 0.7), 0.5), 1.0), false);
            }
        }
        Species::Robot => {
            for s in [-1.0f32, 1.0] {
                if let Some(q) = cx.head.shape.ring_point(s * PI / 2.0, 0.05, 1.04, 0.0) {
                    let c = cx.head.proj(q);
                    let paint = radial(c, r * 0.22, &[(0.0, skin.mix(WHITE, 0.4), 1.0), (1.0, skin.shade(0.6), 1.0)]);
                    cx.fill_outlined(&circle(c, r * 0.2), true, &paint, INK);
                }
            }
            // Antenna.
            let base = cx.head.proj(Vec3::new(0.0, cx.head.shape.top(), 0.0));
            let tip = base + cx.head.up() * (r * 0.42) + Vec2::new((cx.time * 2.0).sin() * r * 0.04, 0.0);
            cx.stroke(polygon(&[base, tip]), skin.shade(0.5), 1.0, r * 0.05);
            let glow = Rgb::hex(&a.eye_color);
            let paint = radial(tip, r * 0.14, &[(0.0, WHITE, 1.0), (0.4, glow, 1.0), (1.0, glow, 0.0)]);
            cx.fill(PathBuilder::from_circle(tip.x, tip.y, r * 0.14), &paint, false);
        }
        Species::Alien => {}
        Species::Human => {
            // Chibi ears are big and sit at eye level.
            let (ear_y, k) = if a.style == AvatarStyle::Chibi { (0.2, 1.45) } else { (0.16, 1.0) };
            for s in [-1.0f32, 1.0] {
                let Some(q) = cx.head.shape.ring_point(s * PI / 2.0, ear_y, 1.0, 0.0) else { continue };
                let n = Vec3::new(s, 0.0, 0.45).norm();
                let facing = cx.head.rot(n).z;
                let c = cx.head.proj(q + Vec3::new(s * 0.03, 0.0, -0.04));
                let up = cx.head.up();
                // Screen-space "outward" for s = +1 (image right), so the ear grows away
                // from the head instead of into it.
                let side = up.perp();
                let wv = (r * 0.1 * (0.45 + 0.55 * facing.max(0.0)) + r * 0.03) * k;
                let hv = r * 0.17 * k;
                let f = Frame2 { o: c, ax: side, ay: up * -1.0 };
                let pts = f.map(&[(s * -0.2 * wv, -hv), (s * wv * 1.05, -hv * 0.75), (s * wv * 1.15, 0.0), (s * wv * 0.6, hv * 0.85), (s * -0.3 * wv, hv * 0.55)]);
                let paint = solid(skin.shade(0.9), 1.0);
                cx.fill_outlined(&pts, true, &paint, skin.shade(0.5));
                let inner = f.map(&[(s * 0.1 * wv, -hv * 0.5), (s * wv * 0.6, -hv * 0.3), (s * 0.4 * wv, hv * 0.4)]);
                cx.stroke(smooth_open(&inner), skin.shade(0.62), 0.7, r * 0.02);
                if a.earrings && facing > -0.2 {
                    let lobe = f.at(s * wv * 0.35, hv * 0.85);
                    cx.fill(PathBuilder::from_circle(lobe.x, lobe.y + r * 0.04, r * 0.035), &solid(Rgb(0.96, 0.82, 0.38), 1.0), false);
                }
            }
        }
    }
}

fn circle(c: Vec2, r: f32) -> Vec<Vec2> {
    (0..16).map(|i| c + Vec2::new(1.0, 0.0).rotate(i as f32 / 16.0 * 2.0 * PI) * r).collect()
}

fn draw_head(cx: &mut Ctx) {
    let r = cx.r();
    let hull = cx.head.hull.clone();
    let skin = cx.skin;
    // Light from the upper left, fixed in view space: the shading stays put while the
    // features turn, which is what makes the head read as a solid.
    let light = cx.head.c + Vec2::new(-0.32 * r, -0.42 * r);
    let paint = match cx.a.style {
        AvatarStyle::Realistic => radial(light, r * 1.75, &[(0.0, skin.mix(WHITE, 0.16), 1.0), (0.5, skin, 1.0), (0.86, skin.shade(0.8), 1.0), (1.0, skin.shade(0.68), 1.0)]),
        AvatarStyle::Anime => radial(light, r * 2.0, &[(0.0, skin.mix(WHITE, 0.06), 1.0), (0.75, skin, 1.0), (1.0, skin.shade(0.93), 1.0)]),
        // Soft, bright vinyl-toy shading.
        AvatarStyle::Chibi => radial(light, r * 1.9, &[(0.0, skin.mix(WHITE, 0.22), 1.0), (0.5, skin, 1.0), (0.85, skin.shade(0.9), 1.0), (1.0, skin.shade(0.8), 1.0)]),
        AvatarStyle::Cartoon => {
            if cx.a.species == Species::Robot {
                radial(light, r * 2.0, &[(0.0, skin.mix(WHITE, 0.45), 1.0), (0.5, skin, 1.0), (1.0, skin.shade(0.62), 1.0)])
            } else {
                solid(skin, 1.0)
            }
        }
    };
    cx.fill(smooth_closed(&hull), &paint, false);
    let w = cx.outline;
    cx.stroke(smooth_closed(&hull), INK, 1.0, w);
    // Keep a mask of the head for clipped shading (cel shadows, scalp).
    cx.mask.clear();
    if let Some(path) = smooth_closed(&hull) {
        cx.mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    }
    if cx.a.style == AvatarStyle::Anime && cx.a.species == Species::Human {
        // Cel shadow on the side of the face turned away from the viewer.
        let turn = cx.head.m[0][2];
        let k = smoothstep(0.06, 0.3, turn.abs());
        if k > 0.0 {
            // yaw > 0 brings the head's left (-x) side nearer: the far side is +x.
            let side = if turn > 0.0 { 1.0 } else { -1.0 };
            let ys: Vec<f32> = (0..=8).map(|i| -0.15 + 1.15 * i as f32 / 8.0).collect();
            let shape = cx.head.shape;
            let mut band: Vec<Vec2> = ys.iter().filter_map(|&y| shape.ring_point(side * 40f32.to_radians(), y, 1.0, 0.0).map(|q| cx.head.proj(q))).collect();
            band.extend(ys.iter().rev().filter_map(|&y| shape.ring_point(side * 150f32.to_radians(), y, 1.0, 0.0).map(|q| cx.head.proj_wrapped(q))));
            if band.len() > 4 {
                cx.fill(smooth_closed(&band), &solid(skin.shade(0.9), k), true);
            }
        }
    }
    if cx.a.style == AvatarStyle::Realistic && cx.a.species == Species::Human {
        // Soft jaw shadow and temple shading.
        let jaw = cx.head.proj(Vec3::new(0.0, 0.95, 0.2));
        let paint = radial(jaw + Vec2::new(0.0, r * 0.25), r * 0.55, &[(0.0, skin.shade(0.6), 0.35), (1.0, skin.shade(0.6), 0.0)]);
        cx.fill(PathBuilder::from_circle(jaw.x, jaw.y + r * 0.25, r * 0.55), &paint, true);
    }
}

/// Ray-cast the cranium: hair-colored above the hairline, lit from the upper left.
fn draw_scalp(cx: &mut Ctx, spec: &HairSpec) {
    let r = cx.r();
    let Some((lo, hi)) = super::bounds(&cx.head.hull) else { return };
    let (w, h) = (cx.pm.width() as i32, cx.pm.height() as i32);
    let (x0, y0) = ((lo.x.floor() as i32).max(0), (lo.y.floor() as i32).max(0));
    let (x1, y1) = ((hi.x.ceil() as i32).min(w - 1), (hi.y.ceil() as i32).min(h - 1));
    let s = cx.head.shape;
    let (rx, ry, rz) = (s.rx * 1.01, s.ry * 1.01, s.rz * 1.01);
    let f = cx.head.f;
    let o_local = cx.head.rot_t(Vec3::new(0.0, 0.0, f));
    let light = Vec3::new(-0.45, -0.6, 0.66).norm();
    let hair = cx.hair;
    let anime = matches!(cx.a.style, AvatarStyle::Anime | AvatarStyle::Cartoon);
    let mask = cx.mask.data();
    let mw = cx.mask.width() as usize;
    let data = cx.pm.data_mut();
    let soft = 2.2f32.to_radians() * (60.0 / r.max(20.0)).clamp(0.4, 2.0);
    for py in y0..=y1 {
        for px in x0..=x1 {
            let m = mask[py as usize * mw + px as usize];
            if m == 0 {
                continue;
            }
            let sx = (px as f32 + 0.5 - cx.head.c.x) / r;
            let sy = (py as f32 + 0.5 - cx.head.c.y) / r;
            let d = cx.head.rot_t(Vec3::new(sx, sy, -f));
            // Ray-ellipsoid intersection in unit-sphere space.
            let o = Vec3::new(o_local.x / rx, (o_local.y - s.cy) / ry, o_local.z / rz);
            let dd = Vec3::new(d.x / rx, d.y / ry, d.z / rz);
            let qa = dd.dot(dd);
            let qb = 2.0 * o.dot(dd);
            let qc = o.dot(o) - 1.0;
            let disc = qb * qb - 4.0 * qa * qc;
            if disc < 0.0 {
                continue;
            }
            let t = (-qb - disc.sqrt()) / (2.0 * qa);
            let q = o + dd * t;
            let lat = (-q.y).clamp(-1.0, 1.0).asin();
            let lon = q.x.atan2(q.z);
            let hl = hairline_at(&spec.hairline, lon.to_degrees()).to_radians();
            let cover = smoothstep(hl - soft, hl + soft, lat);
            if cover <= 0.0 {
                continue;
            }
            let n = cx.head.rot(Vec3::new(q.x / rx, q.y / ry, q.z / rz).norm());
            let lam = n.dot(light).max(0.0);
            let mut col = if anime { hair.shade(if lam > 0.35 { 1.0 } else { 0.84 }) } else { hair.shade(0.55 + 0.6 * lam) };
            // Sheen band ("angel ring") across the crown.
            let band = smoothstep(0.1, 0.0, (lat - 58f32.to_radians()).abs()) * smoothstep(0.2, 0.6, n.z);
            col = col.mix(WHITE, band * if anime { 0.35 } else { 0.18 });
            let a = cover * spec.scalp_alpha * (m as f32 / 255.0);
            let i = (py as usize * w as usize + px as usize) * 4;
            let blend = |dst: u8, src: f32| (src * 255.0 * a + dst as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8;
            data[i] = blend(data[i], col.0);
            data[i + 1] = blend(data[i + 1], col.1);
            data[i + 2] = blend(data[i + 2], col.2);
        }
    }
}

fn hair_point(cx: &Ctx, hp: HairPt) -> Vec2 {
    let v = match hp {
        HairPt::S(lon, lat, r) => cx.head.shape.sphere_point(lon.to_radians(), lat.to_radians(), r),
        HairPt::C(lon, y, r) => {
            let min_w = cx.head.shape.rx * 0.78;
            cx.head.shape.ring_point(lon.to_radians(), y.min(cx.head.shape.chin_y), r, min_w).map(|mut q| {
                q.y = y;
                q
            })
            .unwrap_or_else(|| Vec3::new(lon.to_radians().sin() * cx.head.shape.rx * r, y, 0.0))
        }
    };
    cx.head.proj_wrapped(v)
}

fn hair_paint(cx: &Ctx, top: Vec2, bottom: Vec2) -> Paint<'static> {
    let hair = cx.hair;
    match cx.a.style {
        AvatarStyle::Realistic | AvatarStyle::Chibi => linear(top, bottom, &[(0.0, hair.mix(WHITE, 0.1), 1.0), (0.55, hair, 1.0), (1.0, hair.shade(0.72), 1.0)]),
        _ => linear(top, bottom, &[(0.0, hair, 1.0), (0.7, hair, 1.0), (1.0, hair.shade(0.85), 1.0)]),
    }
}

fn draw_front_hair(cx: &mut Ctx, spec: &HairSpec) {
    if spec.front.is_empty() {
        return;
    }
    let pts: Vec<Vec2> = spec.front.iter().map(|&h| hair_point(cx, h)).collect();
    let r = cx.r();
    let top = cx.head.c + cx.head.up() * r * 1.1;
    let paint = hair_paint(cx, top, cx.head.c);
    let line = cx.hair.shade(0.45).mix(INK, 0.4);
    cx.fill_outlined(&pts, !spec.sharp, &paint, line);
    if cx.a.style == AvatarStyle::Realistic {
        // A few strands for texture.
        for k in 0..5 {
            let lon = -60.0 + k as f32 * 30.0;
            let a = hair_point(cx, HairPt::S(lon, 80.0, 1.1));
            let b = hair_point(cx, HairPt::S(lon * 1.15, 40.0, 1.08));
            cx.stroke(smooth_open(&[a, a.lerp(b, 0.5) + Vec2::new(r * 0.03, 0.0), b]), cx.hair.mix(WHITE, 0.18), 0.35, r * 0.015);
        }
    }
}

fn draw_back_hair(cx: &mut Ctx, spec: &HairSpec) {
    let r = cx.r();
    let line = cx.hair.shade(0.45).mix(INK, 0.4);
    let dark = cx.hair.shade(0.78);
    if !spec.back.is_empty() {
        let pts: Vec<Vec2> = spec.back.iter().map(|&h| hair_point(cx, h)).collect();
        let paint = solid(dark, 1.0);
        cx.fill_outlined(&pts, true, &paint, line);
    }
    let sway = (cx.time * 1.3).sin() * 0.06;
    if spec.twintails {
        for s in [-1.0f32, 1.0] {
            let root = hair_point(cx, HairPt::S(s * 98.0, 30.0, 1.1));
            let dir = cx.head.up() * -1.0;
            let side = dir.perp() * s * -1.0;
            let ph = sway * s;
            let pts = [
                root,
                root + side * (r * 0.45) + dir * (r * 0.1),
                root + side * (r * (0.6 + ph)) + dir * (r * 0.9),
                root + side * (r * (0.45 + ph * 2.0)) + dir * (r * 1.9),
                root + side * (r * (0.3 + ph * 2.5)) + dir * (r * 2.3),
                root + side * (r * (0.15 + ph)) + dir * (r * 1.4),
                root + side * (r * 0.02) + dir * (r * 0.3),
            ];
            let paint = hair_paint(cx, root, root + dir * r * 2.0);
            cx.fill_outlined(&pts, !matches!(cx.a.style, AvatarStyle::Anime) || true, &paint, line);
            let tie = Rgb::hex(&cx.a.accessory_color);
            let tc = root + side * (r * 0.18) + dir * (r * 0.06);
            cx.fill_outlined(&circle(tc, r * 0.09), true, &solid(tie, 1.0), INK);
        }
    }
    if spec.ponytail {
        let root = hair_point(cx, HairPt::S(150.0, 40.0, 1.08));
        let dir = cx.head.up() * -1.0;
        let side = dir.perp() * -1.0;
        let pts = [root, root + side * (r * (0.5 + sway)) + dir * (r * 0.6), root + side * (r * (0.35 + sway * 2.0)) + dir * (r * 1.6), root + side * (r * 0.1) + dir * (r * 0.8)];
        let paint = hair_paint(cx, root, root + dir * r * 1.6);
        cx.fill_outlined(&pts, true, &paint, line);
    }
    if spec.bun {
        let c = cx.head.proj_wrapped(cx.head.shape.sphere_point(PI, 75f32.to_radians(), 1.25));
        let paint = hair_paint(cx, c - Vec2::new(0.0, r * 0.3), c + Vec2::new(0.0, r * 0.3));
        cx.fill_outlined(&circle(c, r * 0.3), true, &paint, line);
    }
}

fn draw_locks(cx: &mut Ctx) {
    let r = cx.r();
    let line = cx.hair.shade(0.45).mix(INK, 0.4);
    let sway = (cx.time * 1.1).sin() * 0.04;
    for s in [-1.0f32, 1.0] {
        let root_a = hair_point(cx, HairPt::C(s * 96.0, 0.2, 1.12));
        let root_b = hair_point(cx, HairPt::C(s * 104.0, 0.25, 1.16));
        let down = Vec2::new(0.0, 1.0);
        let out = Vec2::new(s, 0.0);
        let pts = [root_a, root_a + down * (r * 0.9) + out * (r * 0.05), root_a + down * (r * (1.9 + sway)) + out * (r * 0.25), root_b + down * (r * 1.5) + out * (r * 0.32), root_b];
        let paint = hair_paint(cx, root_a, root_a + down * r * 2.0);
        cx.fill_outlined(&pts, true, &paint, line);
    }
}

// ---------------------------------------------------------------- face

struct Layout {
    eye_x: f32,
    eye_y: f32,
    eye_w: f32,
    brow_dy: f32,
    nose_y: f32,
    mouth_y: f32,
    mouth_w: f32,
}

fn layout(a: &Avatar) -> Layout {
    let mut l = style_layout(a);
    if a.species == Species::Human {
        let k = a.shape;
        // A longer lower face spreads the nose and mouth with it (chin at ~0.85 below the eyes).
        let e0 = l.eye_y;
        let stretch = 1.0 + LENGTH_RANGE * k.length / 0.85;
        l.nose_y = e0 + (l.nose_y - e0) * stretch + 0.05 * k.nose_length;
        l.mouth_y = e0 + (l.mouth_y - e0) * stretch + 0.05 * k.mouth_height;
        l.mouth_y = l.mouth_y.min(Shape::for_avatar(a).chin_y - 0.2).max(l.nose_y + 0.14);
        l.eye_x += 0.035 * k.eye_spacing;
        l.eye_y += 0.05 * k.eye_height;
        l.brow_dy -= 0.04 * k.brow_height;
        l.mouth_w *= 1.0 + 0.22 * k.mouth_width;
    }
    l
}

/// How far the chin moves at the ends of the Face length slider (head units).
const LENGTH_RANGE: f32 = 0.12;

fn style_layout(a: &Avatar) -> Layout {
    let es = a.eye_size;
    match (a.species, a.style) {
        (Species::Robot, _) => Layout { eye_x: 0.34, eye_y: 0.0, eye_w: 0.17 * es, brow_dy: -0.25, nose_y: 0.35, mouth_y: 0.55, mouth_w: 0.3 },
        (Species::Alien, _) => Layout { eye_x: 0.34, eye_y: 0.18, eye_w: 0.22 * es, brow_dy: -0.3, nose_y: 0.48, mouth_y: 0.68, mouth_w: 0.1 },
        (Species::Bear, _) => Layout { eye_x: 0.3, eye_y: 0.1, eye_w: 0.07 * es, brow_dy: -0.14, nose_y: 0.45, mouth_y: 0.68, mouth_w: 0.14 },
        (Species::Cat, _) | (Species::Fox, _) => Layout { eye_x: 0.32, eye_y: 0.16, eye_w: 0.15 * es, brow_dy: -0.22, nose_y: 0.44, mouth_y: 0.56, mouth_w: 0.12 },
        (_, AvatarStyle::Anime) => Layout { eye_x: 0.32, eye_y: 0.24, eye_w: 0.16 * es, brow_dy: -0.25, nose_y: 0.5, mouth_y: 0.72, mouth_w: 0.11 },
        (_, AvatarStyle::Cartoon) => Layout { eye_x: 0.3, eye_y: 0.14, eye_w: 0.12 * es, brow_dy: -0.2, nose_y: 0.42, mouth_y: 0.66, mouth_w: 0.2 },
        (_, AvatarStyle::Chibi) => Layout { eye_x: 0.33, eye_y: 0.2, eye_w: 0.17 * es, brow_dy: -0.27, nose_y: 0.43, mouth_y: 0.61, mouth_w: 0.13 },
        _ => Layout { eye_x: 0.33, eye_y: 0.12, eye_w: 0.135 * es, brow_dy: -0.19, nose_y: 0.43, mouth_y: 0.68, mouth_w: 0.19 },
    }
}

fn vis(facing: f32) -> f32 {
    smoothstep(0.02, 0.3, facing)
}

fn draw_face(cx: &mut Ctx) {
    let a = cx.a;
    let l = layout(a);
    let r = cx.r();
    let skin = cx.skin;
    // Muzzles (cat, fox, bear) sit under the nose and mouth.
    if matches!(a.species, Species::Bear | Species::Cat | Species::Fox) {
        let f = cx.head.frame(0.0, l.nose_y + 0.12, 0.02, 1.0);
        let muzzle = if a.species == Species::Fox { Rgb(0.98, 0.95, 0.9) } else { skin.mix(WHITE, 0.55) };
        let (ru, rv) = if a.species == Species::Bear { (0.3, 0.22) } else { (0.26, 0.17) };
        let pts = f.ellipse(0.0, 0.0, ru, rv);
        let paint = solid(muzzle, 1.0);
        cx.fill(smooth_closed(&pts), &paint, true);
    }
    // Facial hair under the features.
    if a.species == Species::Human && a.facial_hair != FacialHair::None {
        draw_facial_hair(cx, &l);
    }
    // Cheeks: blush grows with the smile.
    let chibi = a.style == AvatarStyle::Chibi;
    if a.blush || matches!(a.style, AvatarStyle::Realistic | AvatarStyle::Chibi) {
        for s in [-1.0f32, 1.0] {
            let (x, y) = if chibi { (s * (l.eye_x + 0.07), l.eye_y + 0.24) } else { (s * (l.eye_x + 0.06), l.eye_y + 0.26) };
            let fv = vis(cx.head.facing(x, y));
            if fv <= 0.0 {
                continue;
            }
            let c = cx.head.proj(cx.head.surf(x, y));
            let amt = if a.blush { 0.3 + 0.35 * cx.e.smile.max(0.0) } else { 0.12 + 0.12 * cx.e.smile.max(0.0) };
            let pink = if chibi { Rgb(0.95, 0.5, 0.48) } else { Rgb(0.95, 0.45, 0.5) };
            let rad = r * if chibi { 0.2 } else { 0.17 };
            let paint = radial(c, rad, &[(0.0, pink, amt * fv), (1.0, pink, 0.0)]);
            cx.fill(PathBuilder::from_circle(c.x, c.y, rad), &paint, true);
            if chibi && a.blush {
                // Little blush ticks.
                let f = cx.head.frame(x, y, 0.0, 0.05);
                let f = if s < 0.0 { f.mirrored() } else { f };
                for k in [-0.5f32, 0.6] {
                    let tick = f.map(&[(k + 0.2, -0.45), (k - 0.1, 0.45)]);
                    cx.stroke(polygon(&tick), pink.shade(0.72), 0.75 * fv, r * 0.016);
                }
            }
        }
    }
    if a.freckles {
        for (i, (x, y)) in [(-0.22, 0.34), (-0.27, 0.3), (-0.18, 0.29), (-0.3, 0.36), (0.22, 0.34), (0.27, 0.3), (0.18, 0.29), (0.3, 0.36), (-0.05, 0.33), (0.05, 0.33)].into_iter().enumerate() {
            let fv = vis(cx.head.facing(x, y));
            let c = cx.head.proj(cx.head.surf(x, y));
            let rr = r * (0.011 + 0.004 * (i % 3) as f32);
            cx.fill(PathBuilder::from_circle(c.x, c.y, rr), &solid(skin.shade(0.62), 0.7 * fv), false);
        }
    }
    draw_nose(cx, &l);
    for (s, blink, brow) in [(-1.0f32, cx.e.blink_a, cx.e.brow_a), (1.0, cx.e.blink_b, cx.e.brow_b)] {
        draw_eye(cx, &l, s, blink);
        draw_brow(cx, &l, s, brow);
    }
    draw_mouth(cx, &l);
}

fn draw_facial_hair(cx: &mut Ctx, l: &Layout) {
    let hair = cx.hair;
    let (alpha, col) = match cx.a.facial_hair {
        FacialHair::Stubble => (0.2, hair.mix(cx.skin.shade(0.5), 0.4)),
        _ => (1.0, hair),
    };
    let s = cx.head.shape;
    if matches!(cx.a.facial_hair, FacialHair::Beard | FacialHair::Stubble) {
        let mut outer = Vec::new();
        for i in 0..=14 {
            let t = i as f32 / 14.0;
            let lon = (-100.0 + 200.0 * t).to_radians();
            let y = 0.2 + 0.8 * (1.0 - (2.0 * t - 1.0).powi(2)).max(0.0).sqrt();
            if let Some(q) = s.ring_point(lon, y.min(s.chin_y), 1.04, 0.0) {
                outer.push(cx.head.proj_wrapped(Vec3::new(q.x, y + if cx.a.facial_hair == FacialHair::Beard { 0.06 } else { 0.0 }, q.z)));
            }
        }
        let mut inner = Vec::new();
        // The cheek line runs from the sideburns down past the mouth corners and under the
        // lower lip.
        let m = l.mouth_y;
        for (x, y) in [(0.62, 0.2), (0.5, 0.4), (0.34, m - 0.02), (0.2, m + 0.12), (0.0, m + 0.15), (-0.2, m + 0.12), (-0.34, m - 0.02), (-0.5, 0.4), (-0.62, 0.2)] {
            inner.push(cx.head.proj_wrapped(cx.head.surf(x, y)));
        }
        outer.extend(inner);
        let paint = solid(col, alpha);
        cx.fill(smooth_closed(&outer), &paint, true);
    }
    if matches!(cx.a.facial_hair, FacialHair::Beard | FacialHair::Mustache) {
        let f = cx.head.frame(0.0, l.mouth_y - 0.07, 0.03, l.mouth_w);
        let pts = f.map(&[(-1.25, 0.25), (-0.6, -0.35), (0.0, -0.25), (0.6, -0.35), (1.25, 0.25), (0.5, 0.05), (0.0, 0.12), (-0.5, 0.05)]);
        cx.fill(smooth_closed(&pts), &solid(hair.shade(0.9), 1.0), false);
    }
}

fn draw_nose(cx: &mut Ctx, l: &Layout) {
    let a = cx.a;
    let r = cx.r();
    let skin = cx.skin;
    let fv = vis(cx.head.facing(0.0, l.nose_y) + 0.2);
    // The tip sticks out of the face, so it moves further than the face when turning.
    let lift = match a.species {
        Species::Human => 0.12,
        Species::Robot | Species::Alien => 0.0,
        _ => 0.08,
    };
    let f = cx.head.frame(0.0, l.nose_y, lift, 1.0);
    match (a.species, a.style) {
        (Species::Robot, _) => {}
        (Species::Alien, _) => {
            for s in [-1.0f32, 1.0] {
                let c = f.at(s * 0.035, 0.0);
                cx.fill(PathBuilder::from_circle(c.x, c.y, r * 0.012), &solid(skin.shade(0.45), fv), false);
            }
        }
        (Species::Bear, _) => {
            let pts = f.ellipse(0.0, -0.02, 0.1, 0.065);
            cx.fill_outlined(&pts, true, &solid(Rgb(0.12, 0.08, 0.07), 1.0), INK);
            let hl = f.at(-0.03, -0.045);
            cx.fill(PathBuilder::from_circle(hl.x, hl.y, r * 0.02), &solid(WHITE, 0.7), false);
        }
        (Species::Cat, _) | (Species::Fox, _) => {
            let pts = f.map(&[(-0.06, -0.03), (0.06, -0.03), (0.0, 0.04)]);
            let col = if a.species == Species::Fox { Rgb(0.15, 0.1, 0.1) } else { Rgb(0.95, 0.5, 0.6) };
            cx.fill_outlined(&pts, true, &solid(col, 1.0), INK);
            // Whiskers.
            for s in [-1.0f32, 1.0] {
                for k in 0..3 {
                    let y = 0.06 + k as f32 * 0.04;
                    let p0 = cx.head.proj(cx.head.surf(s * 0.18, l.nose_y + y));
                    let p1 = cx.head.proj_wrapped(cx.head.surf(s * 0.6, l.nose_y + y - 0.04 + k as f32 * 0.03) + Vec3::new(s * 0.1, 0.0, 0.05));
                    cx.stroke(polygon(&[p0, p1]), INK, 0.8 * fv, r * 0.012);
                }
            }
        }
        (_, AvatarStyle::Anime) => {
            let pts = f.map(&[(0.0, -0.03), (0.025, 0.02)]);
            cx.stroke(smooth_open(&pts), skin.shade(0.6), fv, r * 0.016);
        }
        (_, AvatarStyle::Cartoon) => {
            let pts = f.map(&[(-0.08, 0.02), (-0.05, -0.06), (0.05, -0.06), (0.08, 0.02)]);
            cx.stroke(smooth_open(&pts), INK, fv, cx.outline * 0.8);
        }
        (_, AvatarStyle::Chibi) => {
            // A round button: soft shadow underneath, lit ball on top.
            let shadow = f.ellipse(0.01, 0.035, 0.07, 0.035);
            cx.fill(smooth_closed(&shadow), &solid(skin.shade(0.78), 0.45 * fv), false);
            let c = f.at(0.0, 0.0);
            let rad = r * 0.06;
            let paint = radial(c + Vec2::new(-rad * 0.3, -rad * 0.35), rad * 1.25, &[(0.0, skin.mix(WHITE, 0.3), fv), (0.6, skin.mix(Rgb(0.95, 0.6, 0.55), 0.18), fv), (1.0, skin.shade(0.9), 0.0)]);
            cx.fill(PathBuilder::from_circle(c.x, c.y, rad), &paint, false);
        }
        _ => {
            // Realistic: shadow on the far side, nostrils, highlight on the tip.
            let side = if cx.head.m[0][2] > 0.0 { -1.0 } else { 1.0 };
            let bridge = cx.head.frame(0.0, (l.nose_y + l.eye_y) / 2.0, lift * 0.5, 1.0);
            let shade = [bridge.at(side * 0.04, -0.12), f.at(side * 0.07, -0.02), f.at(side * 0.05, 0.04), bridge.at(side * 0.015, -0.1)];
            cx.fill(smooth_closed(&shade), &solid(skin.shade(0.72), 0.45 * fv), false);
            let tip = f.at(0.0, -0.005);
            let paint = radial(tip, r * 0.08, &[(0.0, skin.mix(WHITE, 0.2), 0.55 * fv), (1.0, skin, 0.0)]);
            cx.fill(PathBuilder::from_circle(tip.x, tip.y, r * 0.08), &paint, false);
            for s in [-1.0f32, 1.0] {
                let pts = f.ellipse(s * 0.04, 0.035, 0.022, 0.012);
                cx.fill(smooth_closed(&pts), &solid(skin.shade(0.38), 0.7 * fv), false);
            }
            let wing = f.map(&[(-0.075, 0.0), (-0.07, 0.04), (-0.03, 0.055)]);
            cx.stroke(smooth_open(&wing), skin.shade(0.55), 0.5 * fv, r * 0.012);
            let wing = f.map(&[(0.075, 0.0), (0.07, 0.04), (0.03, 0.055)]);
            cx.stroke(smooth_open(&wing), skin.shade(0.55), 0.5 * fv, r * 0.012);
        }
    }
}

fn draw_eye(cx: &mut Ctx, l: &Layout, s: f32, blink: f32) {
    let a = cx.a;
    let r = cx.r();
    let (x, y) = (s * l.eye_x, l.eye_y);
    let fv = vis(cx.head.facing(x, y));
    if fv <= 0.0 {
        return;
    }
    // Eye frame: local u points away from the nose, 1 unit = eye half-width.
    let f = cx.head.frame(x, y, 0.0, l.eye_w);
    let f = if s < 0.0 { f.mirrored() } else { f };
    // Only a real smile narrows the eyes: talking moves the mouth corners a little all the
    // time, and following that would make the lids twitch with every word.
    let squint = smoothstep(0.35, 0.85, cx.e.smile) * 0.25;
    let open = ((1.0 - blink) * (1.0 - squint)).clamp(0.0, 1.0);
    let (gx, gy) = (cx.e.gaze_x * s, cx.e.gaze_y);
    let ink = INK;
    let eye_col = Rgb::hex(&a.eye_color);

    if a.species == Species::Robot {
        let h = 0.55 * open.max(0.08);
        let pts = f.map(&[(-0.9, -h), (0.9, -h), (0.9, h), (-0.9, h)]);
        let glow = eye_col;
        let c = f.at(gx * 0.12, gy * 0.1);
        let paint = radial(c, r * l.eye_w * 2.0, &[(0.0, glow, 0.55), (1.0, glow, 0.0)]);
        cx.fill(PathBuilder::from_circle(c.x, c.y, r * l.eye_w * 2.0), &paint, false);
        let pts: Vec<Vec2> = pts.iter().map(|q| *q + (c - f.o)).collect();
        cx.fill(smooth_closed(&pts), &solid(glow.mix(WHITE, 0.35), 1.0), false);
        return;
    }
    if a.species == Species::Alien {
        let h = 0.6 * open.max(0.06);
        let pts = f.map(&[(-1.0, 0.25), (-0.2, -h), (1.1, -h * 0.7), (0.6, h * 0.8), (-0.4, h * 0.7)]);
        cx.fill_outlined(&pts, true, &solid(Rgb(0.04, 0.04, 0.06), fv), INK);
        let g = f.at(-0.2 + gx * 0.1, -0.15);
        cx.fill(PathBuilder::from_circle(g.x, g.y, r * l.eye_w * 0.18), &solid(WHITE, 0.85 * fv * open.min(1.0)), false);
        return;
    }
    if a.species == Species::Bear || (a.style == AvatarStyle::Cartoon && a.eyes == EyeStyle::Round && a.species != Species::Cat) {
        // Bead / button eyes.
        if open < 0.2 {
            let pts = f.map(&[(-0.9, 0.0), (0.0, 0.35), (0.9, 0.0)]);
            cx.stroke(smooth_open(&pts), ink, fv, r * 0.03);
            return;
        }
        if a.species != Species::Bear {
            let pts = f.ellipse(0.0, 0.0, 1.0, 1.1 * open);
            cx.fill_outlined(&pts, true, &solid(WHITE, fv), ink);
        }
        let pr = if a.species == Species::Bear { 1.0 } else { 0.5 };
        let c = f.at(gx * 0.35, gy * 0.3);
        let pts: Vec<Vec2> = f.ellipse(0.0, 0.0, pr, pr * open.max(0.3)).iter().map(|q| *q + (c - f.o)).collect();
        cx.fill(smooth_closed(&pts), &solid(Rgb::hex(&a.eye_color).shade(0.6), fv), false);
        let hl = c + (f.at(-0.25, -0.3) - f.o) * pr;
        cx.fill(PathBuilder::from_circle(hl.x, hl.y, r * l.eye_w * 0.2 * pr), &solid(WHITE, 0.9 * fv), false);
        return;
    }

    let chibi = a.style == AvatarStyle::Chibi;
    let anime = a.style == AvatarStyle::Anime || a.eyes == EyeStyle::Sparkle || chibi;
    // Lid shapes (local u from inner corner -1 to outer corner +1).
    let (up_h, lo_h, tilt) = match a.eyes {
        _ if chibi => (if a.eyes == EyeStyle::Sleepy { 0.75 } else { 1.0 }, 0.92, if a.eyes == EyeStyle::Almond { -0.08 } else { 0.0 }),
        EyeStyle::Almond => (0.62, 0.36, -0.12),
        EyeStyle::Sleepy => (0.42, 0.34, 0.0),
        EyeStyle::Cat => (0.7, 0.45, -0.22),
        EyeStyle::Sparkle => (1.05, 0.7, -0.05),
        EyeStyle::Round => (0.72, 0.5, 0.0),
    };
    let (up_h, lo_h) = if anime && !chibi && a.eyes != EyeStyle::Sparkle { (up_h * 1.35, lo_h * 1.3) } else { (up_h, lo_h) };
    let lid = |k: f32| (k * up_h * open.max(0.0), k * lo_h * open.max(0.0));
    let (uh, lh) = lid(1.0);
    if open < 0.12 {
        // Closed: a lash line, curved up when smiling (^ ^).
        let happy = cx.e.smile > 0.3;
        let bend = if happy { -0.35 } else { 0.2 };
        let pts = f.map(&[(-1.0, 0.05), (0.0, bend), (1.0, 0.05 + tilt)]);
        let w = if anime { r * 0.035 } else { r * 0.022 };
        cx.stroke(smooth_open(&pts), ink, fv, w);
        return;
    }
    let outline: Vec<Vec2> = f.map(&[(-1.0, 0.0), (-0.55, -uh * 0.85), (0.1, -uh), (0.7, -uh * 0.8 + tilt), (1.0, tilt), (0.6, lh * 0.9 + tilt * 0.3), (0.0, lh), (-0.6, lh * 0.75)]);
    // Socket shading (realistic).
    if a.style == AvatarStyle::Realistic {
        let c = f.at(0.0, -0.4);
        let paint = radial(c, r * l.eye_w * 1.5, &[(0.0, cx.skin.shade(0.72), 0.35 * fv), (1.0, cx.skin.shade(0.72), 0.0)]);
        cx.fill(PathBuilder::from_circle(c.x, c.y, r * l.eye_w * 1.5), &paint, false);
    }
    let sclera = if a.style == AvatarStyle::Realistic { Rgb(0.95, 0.93, 0.9) } else { WHITE };
    cx.fill(smooth_closed(&outline), &solid(sclera, fv), false);
    // Iris and pupil, clipped to the eye opening.
    cx.mask.clear();
    if let Some(path) = smooth_closed(&outline) {
        cx.mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    }
    let (iris_r, iris_h) = if chibi { (0.8, 0.98) } else if anime { (0.62, 0.95) } else { (0.48, 0.48) };
    let ic = f.at(0.05 + gx * 0.38, (gy * 0.25 + if anime { 0.05 } else { 0.0 }) * up_h);
    let iris: Vec<Vec2> = f.ellipse(0.0, 0.0, iris_r, iris_h * up_h.max(0.6)).iter().map(|q| *q + (ic - f.o)).collect();
    let ir = r * l.eye_w * iris_r;
    let paint = if chibi {
        // Glossy toy eyes: dark on top, a warm glow at the bottom.
        linear(ic - (f.ay * (iris_h * up_h)), ic + (f.ay * (iris_h * up_h)), &[(0.0, eye_col.shade(0.35), fv), (0.6, eye_col.shade(0.8), fv), (1.0, eye_col.mix(WHITE, 0.28), fv)])
    } else if anime {
        linear(ic - (f.ay * (iris_h * up_h)), ic + (f.ay * (iris_h * up_h)), &[(0.0, eye_col.shade(0.4), fv), (0.55, eye_col, fv), (1.0, eye_col.mix(WHITE, 0.45), fv)])
    } else {
        radial(ic, ir * 1.1, &[(0.0, eye_col.mix(WHITE, 0.25), fv), (0.6, eye_col, fv), (1.0, eye_col.shade(0.45), fv)])
    };
    cx.fill(smooth_closed(&iris), &paint, true);
    let pupil: Vec<Vec2> = if a.eyes == EyeStyle::Cat {
        f.ellipse(0.0, 0.0, 0.1, 0.75 * up_h).iter().map(|q| *q + (ic - f.o)).collect()
    } else {
        let pr = if chibi { 0.4 } else if anime { 0.3 } else { 0.22 };
        f.ellipse(0.0, 0.0, pr, pr * if chibi { 1.1 } else if anime { 1.4 } else { 1.0 }).iter().map(|q| *q + (ic - f.o)).collect()
    };
    cx.fill(smooth_closed(&pupil), &solid(Rgb(0.03, 0.03, 0.04), fv), true);
    // Highlights.
    let h1 = ic + (f.at(if chibi { -0.25 } else { -0.22 }, -0.3 * up_h) - f.o);
    let hr = if chibi { r * l.eye_w * 0.3 } else if anime { r * l.eye_w * 0.24 } else { r * l.eye_w * 0.12 };
    cx.fill(PathBuilder::from_circle(h1.x, h1.y, hr), &solid(WHITE, 0.95 * fv), true);
    if anime {
        let h2 = ic + (f.at(0.22, 0.4 * up_h) - f.o);
        cx.fill(PathBuilder::from_circle(h2.x, h2.y, hr * 0.5), &solid(WHITE, 0.85 * fv), true);
    }
    // Upper lid shadow on the eyeball (realistic).
    if a.style == AvatarStyle::Realistic {
        let shadow = f.map(&[(-1.1, -0.1), (0.0, -uh * 1.2), (1.1, tilt - 0.1), (0.6, -uh * 0.45), (-0.5, -uh * 0.45)]);
        cx.fill(smooth_closed(&shadow), &solid(cx.skin.shade(0.5), 0.25 * fv), true);
    }
    // Lash line and lower lid.
    let lash_w = match (anime, a.build) {
        _ if chibi => r * 0.03,
        (true, _) => r * 0.042,
        (false, Build::Feminine) => r * 0.026,
        _ => r * 0.016,
    };
    let upper = f.map(&[(-1.0, 0.0), (-0.55, -uh * 0.85), (0.1, -uh), (0.7, -uh * 0.8 + tilt), (1.05, tilt - 0.02)]);
    cx.stroke(smooth_open(&upper), ink, fv, lash_w);
    if chibi {
        // Two short lashes at the outer corner.
        for (u, v, du, dv) in [(0.78, -uh * 0.62, 0.22, -0.2), (0.95, -uh * 0.3, 0.26, -0.08)] {
            let lash = f.map(&[(u, v + tilt), (u + du, v + dv + tilt)]);
            cx.stroke(polygon(&lash), ink, fv, lash_w * 0.6);
        }
    } else if anime || a.build == Build::Feminine {
        // Outer lash flick.
        let flick = f.map(&[(0.85, -uh * 0.5 + tilt), (1.25, -uh * 0.75 + tilt), (1.05, tilt)]);
        cx.fill(smooth_closed(&flick), &solid(ink, fv), false);
    }
    let lower = f.map(&[(-0.6, lh * 0.75), (0.0, lh), (0.6, lh * 0.9 + tilt * 0.3)]);
    let lower_col = if chibi { cx.skin.shade(0.7) } else if anime { ink } else { cx.skin.shade(0.55) };
    cx.stroke(smooth_open(&lower), lower_col, 0.6 * fv, lash_w * 0.35);
    if a.style == AvatarStyle::Realistic {
        let crease = f.map(&[(-0.7, -uh - 0.25), (0.1, -uh - 0.42), (0.85, -uh * 0.8 - 0.25 + tilt)]);
        cx.stroke(smooth_open(&crease), cx.skin.shade(0.6), 0.6 * fv, r * 0.012);
    }
}

fn draw_brow(cx: &mut Ctx, l: &Layout, s: f32, raise: f32) {
    let a = cx.a;
    if matches!(a.species, Species::Robot | Species::Bear | Species::Alien) {
        return;
    }
    let r = cx.r();
    let raise = raise.clamp(-1.0, 1.0);
    let (x, y) = (s * (l.eye_x + 0.01), l.eye_y + l.brow_dy - 0.06 * raise);
    let fv = vis(cx.head.facing(x, y));
    if fv <= 0.0 {
        return;
    }
    let f = cx.head.frame(x, y, 0.01, l.eye_w * 1.15);
    let f = if s < 0.0 { f.mirrored() } else { f };
    // Inner end drops when frowning (angry), rises when worried.
    let inner = if raise < 0.0 { 0.32 * -raise } else { -0.12 * raise };
    let arch = 0.18 + 0.12 * raise.max(0.0);
    let pts = if a.style == AvatarStyle::Chibi {
        // Short, soft arcs.
        f.map(&[(-0.6, inner * 0.8 + 0.02), (0.0, -arch - 0.04), (0.6, 0.02)])
    } else {
        f.map(&[(-0.95, inner), (-0.2, -arch), (0.55, -arch * 0.8), (1.05, 0.05)])
    };
    let (col, w) = match (a.style, a.build) {
        (AvatarStyle::Anime, _) => (cx.hair.shade(0.75), r * 0.024),
        (AvatarStyle::Chibi, _) => (cx.hair.shade(0.9), r * 0.042),
        (_, Build::Masculine) => (cx.hair.shade(0.8), r * 0.05),
        (_, Build::Feminine) => (cx.hair.shade(0.85), r * 0.03),
        _ => (cx.hair.shade(0.82), r * 0.04),
    };
    let col = if matches!(a.species, Species::Cat | Species::Fox) { cx.skin.shade(0.55) } else { col };
    cx.stroke(smooth_open(&pts), col, fv, w);
}

fn draw_mouth(cx: &mut Ctx, l: &Layout) {
    let a = cx.a;
    let r = cx.r();
    let e = cx.e;
    let fv = vis(cx.head.facing(0.0, l.mouth_y) + 0.15);
    if fv <= 0.0 {
        return;
    }
    let f = cx.head.frame(0.0, l.mouth_y, 0.0, l.mouth_w);
    let open = e.mouth_open.clamp(0.0, 1.0);
    let smile = e.smile.clamp(-1.0, 1.0);
    let wide = 1.0 + 0.22 * smile.max(0.0) - 0.15 * open;
    let lift = -0.35 * smile;
    let ink = INK;

    if a.species == Species::Robot {
        // A speaker grille whose bars pulse with the mouth.
        let glow = Rgb::hex(&a.eye_color);
        let hh = 0.25 + 0.6 * open;
        let grille = f.map(&[(-1.0, -hh), (1.0, -hh), (1.0, hh), (-1.0, hh)]);
        cx.fill(smooth_closed(&grille), &solid(Rgb(0.08, 0.1, 0.13), fv), false);
        for k in 0..7 {
            let u = -0.8 + k as f32 * 0.267;
            let amp = hh * (0.25 + 0.75 * open * (0.5 + 0.5 * (cx.time * 9.0 + k as f32 * 1.3).sin()));
            cx.stroke(polygon(&[f.at(u, -amp), f.at(u, amp)]), glow, fv, r * 0.03);
        }
        return;
    }

    // Tracked lips: the mouth follows them point for point (a cat keeps its ω when closed).
    if let Some(m) = e.mouth {
        if !(a.species == Species::Cat && m.gap() < CLOSED_GAP) {
            draw_lips(cx, l, &m, fv);
            return;
        }
    }

    let corners = ((-wide, lift), (wide, lift));
    if open < 0.08 {
        // Closed mouth: a curve, with lips for realistic faces.
        let mid = 0.12 * smile;
        let pts = f.map(&[(corners.0 .0, corners.0 .1), (-0.45 * wide, lift * 0.3 + mid * 0.8), (0.0, mid), (0.45 * wide, lift * 0.3 + mid * 0.8), (corners.1 .0, corners.1 .1)]);
        if a.species == Species::Cat {
            // ω
            let w = f.map(&[(-0.9, -0.1), (-0.45, 0.25), (0.0, -0.05), (0.45, 0.25), (0.9, -0.1)]);
            cx.stroke(smooth_open(&w), ink, fv, r * 0.022);
            return;
        }
        if a.style == AvatarStyle::Realistic && a.species == Species::Human {
            let lip = Rgb::hex(&a.lip_color);
            let upper = f.map(&[(corners.0 .0, corners.0 .1), (-0.5, -0.28 + mid), (-0.12, -0.2 + mid), (0.0, -0.24 + mid), (0.12, -0.2 + mid), (0.5, -0.28 + mid), (corners.1 .0, corners.1 .1), (0.0, mid)]);
            cx.fill(smooth_closed(&upper), &solid(lip.shade(0.85), fv), false);
            let lower = f.map(&[(corners.0 .0, corners.0 .1), (0.0, mid), (corners.1 .0, corners.1 .1), (0.45, 0.3 + mid * 0.5), (0.0, 0.36 + mid * 0.4), (-0.45, 0.3 + mid * 0.5)]);
            cx.fill(smooth_closed(&lower), &solid(lip, fv), false);
            let hl = f.at(0.0, 0.2 + mid * 0.4);
            cx.fill(PathBuilder::from_circle(hl.x, hl.y, r * l.mouth_w * 0.18), &solid(lip.mix(WHITE, 0.4), 0.35 * fv), false);
            cx.stroke(smooth_open(&pts), lip.shade(0.45), fv, r * 0.012);
        } else {
            let w = if a.style == AvatarStyle::Cartoon { (cx.outline * 0.9).max(r * 0.02) } else { r * 0.018 };
            let col = if a.style == AvatarStyle::Chibi { Rgb::hex(&a.lip_color).shade(0.85) } else { ink };
            cx.stroke(smooth_open(&pts), col, fv, if a.style == AvatarStyle::Chibi { r * 0.024 } else { w });
        }
        return;
    }
    // Open mouth: dark interior with teeth and tongue.
    let depth = 0.25 + 1.25 * open;
    let top = -0.18 + 0.1 * smile.max(0.0);
    let outline = f.map(&[
        (corners.0 .0, corners.0 .1),
        (-0.5 * wide, top + lift * 0.4),
        (0.0, top - 0.04),
        (0.5 * wide, top + lift * 0.4),
        (corners.1 .0, corners.1 .1),
        (0.55 * wide, depth * 0.8 + lift * 0.3),
        (0.0, depth),
        (-0.55 * wide, depth * 0.8 + lift * 0.3),
    ]);
    let inside = Rgb(0.32, 0.07, 0.1);
    cx.fill(smooth_closed(&outline), &solid(inside, fv), false);
    cx.mask.clear();
    if let Some(path) = smooth_closed(&outline) {
        cx.mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    }
    if a.style != AvatarStyle::Anime || open > 0.5 {
        let teeth = f.map(&[(-1.2, top - 0.3), (1.2, top - 0.3), (1.2, top + 0.2), (-1.2, top + 0.2)]);
        cx.fill(polygon(&teeth), &solid(WHITE.shade(0.97), fv), true);
    }
    let tongue = f.ellipse(0.0, depth * 0.95, 0.55 * wide, 0.32 + 0.3 * open);
    cx.fill(smooth_closed(&tongue), &solid(Rgb(0.88, 0.42, 0.45), fv), true);
    let w = match a.style {
        AvatarStyle::Realistic => r * 0.014,
        AvatarStyle::Anime | AvatarStyle::Chibi => r * 0.02,
        AvatarStyle::Cartoon => cx.outline.max(r * 0.02),
    };
    let line = if matches!(a.style, AvatarStyle::Realistic | AvatarStyle::Chibi) && a.species == Species::Human { Rgb::hex(&a.lip_color).shade(0.7) } else { ink };
    cx.stroke(smooth_closed(&outline), line, fv, w);
}

/// Below this opening (in half mouth widths) tracked lips are drawn closed.
const CLOSED_GAP: f32 = 0.06;

/// A mouth shaped by the user's tracked lips.
fn draw_lips(cx: &mut Ctx, l: &Layout, m: &MouthShape, fv: f32) {
    let a = cx.a;
    let r = cx.r();
    let realistic = a.style == AvatarStyle::Realistic && a.species == Species::Human;
    // Stylized mouths are small: they open further so speech still reads.
    let kv = match (a.species, a.style) {
        (Species::Human, AvatarStyle::Realistic) => 1.0,
        (Species::Human, AvatarStyle::Cartoon) => 1.3,
        (Species::Human, AvatarStyle::Anime) => 1.6,
        (Species::Human, AvatarStyle::Chibi) => 1.4,
        _ => 1.5,
    };
    // The mouth wraps around the face surface and stays above the chin.
    let max_y = cx.head.shape.chin_y - 0.1;
    let to = |h: &Head, p: Vec2| -> Vec2 { h.proj(h.surf(p.x * l.mouth_w, (l.mouth_y + p.y * kv * l.mouth_w).min(max_y))) };
    let map = |h: &Head, pts: &[Vec2]| pts.iter().map(|p| to(h, *p)).collect::<Vec<_>>();
    let s = LIP_SAMPLES;
    // Upper and lower inner edges, corner to corner (left to right).
    let inner_top: Vec<Vec2> = m.inner[..=s + 1].to_vec();
    let inner_bottom: Vec<Vec2> = std::iter::once(m.inner[0]).chain(m.inner[s + 2..].iter().rev().copied()).chain(std::iter::once(m.inner[s + 1])).collect();
    // Outer lower edge, right corner to left corner.
    let outer_bottom: Vec<Vec2> = std::iter::once(m.outer[s + 1]).chain(m.outer[s + 2..].iter().copied()).chain(std::iter::once(m.outer[0])).collect();
    let open = m.gap() >= CLOSED_GAP;
    let line_w = match a.style {
        AvatarStyle::Realistic => r * 0.014,
        AvatarStyle::Anime | AvatarStyle::Chibi => r * 0.02,
        AvatarStyle::Cartoon => cx.outline.max(r * 0.02),
    };
    // Chibi mouths are drawn in a deep lip color instead of ink.
    let ink = if a.style == AvatarStyle::Chibi { Rgb::hex(&a.lip_color).shade(0.8) } else { INK };

    if !open {
        let seam: Vec<Vec2> = inner_top.iter().zip(&inner_bottom).map(|(t, b)| t.mid(*b)).collect();
        if realistic {
            let lip = Rgb::hex(&a.lip_color);
            let upper: Vec<Vec2> = m.outer[..=s + 1].iter().copied().chain(seam.iter().rev().copied()).collect();
            let lower: Vec<Vec2> = seam.iter().copied().chain(outer_bottom.iter().copied()).collect();
            cx.fill(smooth_closed(&map(&cx.head, &upper)), &solid(lip.shade(0.85), fv), false);
            cx.fill(smooth_closed(&map(&cx.head, &lower)), &solid(lip, fv), false);
            let (_, b) = MouthShape::edge(&m.outer, s / 2);
            let hl = to(&cx.head, seam[s / 2 + 1].lerp(b, 0.55));
            cx.fill(PathBuilder::from_circle(hl.x, hl.y, r * l.mouth_w * 0.18), &solid(lip.mix(WHITE, 0.4), 0.35 * fv), false);
            cx.stroke(smooth_open(&map(&cx.head, &seam)), lip.shade(0.45), fv, r * 0.012);
        } else {
            let w = match a.style {
                AvatarStyle::Cartoon => (cx.outline * 0.9).max(r * 0.02),
                AvatarStyle::Chibi => r * 0.024,
                _ => r * 0.018,
            };
            cx.stroke(smooth_open(&map(&cx.head, &seam)), ink, fv, w);
        }
        return;
    }

    // Open: lips around a dark opening with teeth and tongue.
    let gap = m.gap();
    if realistic {
        let lip = Rgb::hex(&a.lip_color);
        cx.fill(smooth_closed(&map(&cx.head, &m.outer)), &solid(lip.shade(0.85), fv), false);
        let lower: Vec<Vec2> = inner_bottom.iter().copied().chain(outer_bottom.iter().copied()).collect();
        cx.fill(smooth_closed(&map(&cx.head, &lower)), &solid(lip, fv), false);
    }
    let opening = smooth_closed(&map(&cx.head, &m.inner));
    cx.fill(opening.clone(), &solid(Rgb(0.32, 0.07, 0.1), fv), false);
    cx.mask.clear();
    if let Some(path) = &opening {
        cx.mask.fill_path(path, FillRule::Winding, true, Transform::identity());
    }
    if a.style != AvatarStyle::Anime || gap * kv > 0.5 {
        // Upper teeth hang from the upper lip.
        let band: Vec<Vec2> = inner_top.iter().map(|p| Vec2::new(p.x * 1.1, p.y - 0.4)).chain(inner_top.iter().rev().map(|p| Vec2::new(p.x * 1.1, p.y + 0.2 / kv))).collect();
        cx.fill(polygon(&map(&cx.head, &band)), &solid(WHITE.shade(0.97), fv), true);
        if gap > 0.7 {
            let band: Vec<Vec2> = inner_bottom.iter().map(|p| Vec2::new(p.x * 1.1, p.y - 0.12 / kv)).chain(inner_bottom.iter().rev().map(|p| Vec2::new(p.x * 1.1, p.y + 0.4))).collect();
            cx.fill(polygon(&map(&cx.head, &band)), &solid(WHITE.shade(0.9), fv), true);
        }
    }
    let (_, low) = MouthShape::edge(&m.inner, s / 2);
    let tongue: Vec<Vec2> = (0..20)
        .map(|i| {
            let t = i as f32 / 20.0 * 2.0 * PI;
            Vec2::new(0.55 * t.cos(), low.y - 0.06 + (0.12 + 0.15 * gap.min(1.0)) * t.sin())
        })
        .collect();
    cx.fill(smooth_closed(&map(&cx.head, &tongue)), &solid(Rgb(0.88, 0.42, 0.45), fv), true);
    let line = if realistic { Rgb::hex(&a.lip_color).shade(0.7) } else { ink };
    cx.stroke(opening, line, fv, if realistic { r * 0.01 } else { line_w });
}

// ---------------------------------------------------------------- accessories

fn draw_headwear(cx: &mut Ctx) {
    let a = cx.a;
    let r = cx.r();
    let col = Rgb::hex(&a.accessory_color);
    let line = INK;
    fn sp(h: &Head, lon: f32, lat: f32, k: f32) -> Vec2 {
        h.proj_wrapped(h.shape.sphere_point(lon.to_radians(), lat.to_radians(), k))
    }
    match a.headwear {
        Headwear::None => {}
        Headwear::Topi => draw_topi(cx, false),
        Headwear::DhakaTopi => draw_topi(cx, true),
        Headwear::Beanie => {
            let mut pts = vec![];
            for i in 0..=10 {
                let lon = -105.0 + 21.0 * i as f32;
                pts.push(sp(&cx.head, lon, 22.0, 1.12));
            }
            for i in 0..=10 {
                let t = i as f32 / 10.0;
                pts.push(sp(&cx.head, 105.0 - 210.0 * t, 22.0 + 70.0 * (PI * t).sin(), 1.22));
            }
            let paint = linear(cx.head.c + cx.head.up() * r * 1.2, cx.head.c, &[(0.0, col.mix(WHITE, 0.12), 1.0), (1.0, col.shade(0.8), 1.0)]);
            cx.fill_outlined(&pts, true, &paint, line);
            let mut band = vec![];
            for i in 0..=10 {
                band.push(sp(&cx.head, -108.0 + 21.6 * i as f32, 20.0, 1.15));
            }
            for i in (0..=10).rev() {
                band.push(sp(&cx.head, -108.0 + 21.6 * i as f32, 36.0, 1.17));
            }
            cx.fill_outlined(&band, true, &solid(col.shade(0.82), 1.0), line);
        }
        Headwear::Cap => {
            let mut crown = vec![];
            for i in 0..=10 {
                crown.push(sp(&cx.head, -100.0 + 20.0 * i as f32, 24.0, 1.1));
            }
            for i in 0..=10 {
                let t = i as f32 / 10.0;
                crown.push(sp(&cx.head, 100.0 - 200.0 * t, 24.0 + 62.0 * (PI * t).sin(), 1.14));
            }
            cx.fill_outlined(&crown, true, &solid(col, 1.0), line);
            // Brim sticks out in front.
            let s = cx.head.shape;
            let brim3: Vec<Vec3> = (0..=8).map(|i| {
                let lon = (-70.0 + 17.5 * i as f32).to_radians();
                s.sphere_point(lon, 24f32.to_radians(), 1.1)
            })
            .collect();
            let mut brim: Vec<Vec2> = brim3.iter().map(|v| cx.head.proj(*v)).collect();
            for v in brim3.iter().rev() {
                brim.push(cx.head.proj(*v + Vec3::new(v.x * 0.2, 0.08, 0.55)));
            }
            cx.fill_outlined(&brim, true, &solid(col.shade(0.78), 1.0), line);
        }
        Headwear::Headphones => {
            let band: Vec<Vec2> = (0..=12).map(|i| sp(&cx.head, -95.0 + 190.0 * i as f32 / 12.0, 10.0 + 78.0 * (PI * i as f32 / 12.0).sin(), 1.2)).collect();
            cx.stroke(smooth_open(&band), col.shade(0.6), 1.0, r * 0.12);
            cx.stroke(smooth_open(&band), col, 1.0, r * 0.07);
            for side in [-1.0f32, 1.0] {
                if let Some(q) = cx.head.shape.ring_point(side * PI / 2.0, 0.12, 1.12, 0.0) {
                    let c = cx.head.proj_wrapped(q);
                    let up = cx.head.up();
                    let f = Frame2 { o: c, ax: up.perp() * -(r * 0.14), ay: up * -(r * 0.24) };
                    let pts = f.ellipse(0.0, 0.0, 1.0, 1.0);
                    cx.fill_outlined(&pts, true, &solid(col.shade(0.75), 1.0), line);
                    let inner = f.ellipse(0.0, 0.0, 0.55, 0.65);
                    cx.fill(smooth_closed(&inner), &solid(col.shade(0.5), 1.0), false);
                }
            }
        }
        Headwear::Bow => {
            let c = sp(&cx.head, 38.0, 62.0, 1.14);
            let up = cx.head.up();
            let side = up.perp() * -1.0;
            for s in [-1.0f32, 1.0] {
                let pts = [c, c + side * (s * r * 0.34) + up * (r * 0.18), c + side * (s * r * 0.38) - up * (r * 0.16)];
                cx.fill_outlined(&pts, true, &solid(col, 1.0), line);
            }
            cx.fill_outlined(&circle(c, r * 0.08), true, &solid(col.shade(0.8), 1.0), line);
        }
        Headwear::CatEars => {
            for s in [-1.0f32, 1.0] {
                let b0 = sp(&cx.head, s * 25.0, 62.0, 1.08);
                let b1 = sp(&cx.head, s * 62.0, 40.0, 1.08);
                let up = cx.head.up();
                let tip = b0.mid(b1) + up * (r * 0.5) + up.perp() * (-s * r * 0.08);
                let pts = [b0, tip, b1];
                let ec = Rgb::hex(&a.accessory_color);
                cx.fill_outlined(&pts, false, &solid(ec, 1.0), line);
                let inner = [b0.lerp(b1, 0.25), tip.lerp(b0.mid(b1), 0.3), b1.lerp(b0, 0.25)];
                cx.fill(polygon(&inner), &solid(Rgb(0.98, 0.72, 0.78), 1.0), false);
            }
        }
        Headwear::Crown => {
            let mut pts = vec![];
            for i in 0..=8 {
                pts.push(sp(&cx.head, -70.0 + 17.5 * i as f32, 46.0, 1.12));
            }
            let up = cx.head.up();
            let base: Vec<Vec2> = pts.clone();
            for (i, b) in base.iter().enumerate().rev() {
                let hgt = if i % 2 == 0 { 0.42 } else { 0.2 };
                pts.push(*b + up * (r * hgt));
            }
            let gold = Rgb(0.98, 0.78, 0.25);
            let paint = linear(base[4], base[4] + up * r * 0.4, &[(0.0, gold.shade(0.8), 1.0), (1.0, gold.mix(WHITE, 0.3), 1.0)]);
            cx.fill_outlined(&pts, false, &paint, gold.shade(0.5));
            for (i, b) in base.iter().enumerate() {
                if i % 2 == 0 {
                    let j = *b + up * (r * 0.1);
                    cx.fill(PathBuilder::from_circle(j.x, j.y, r * 0.03), &solid(Rgb(0.85, 0.15, 0.3), 1.0), false);
                }
            }
        }
    }
}

/// The Nepali topi: a brimless cap whose walls rise almost straight from a band around the
/// head, taller at the front. Built in 3D so it turns and tilts with the head; the Dhaka
/// version is covered in woven motifs that wrap around it.
fn draw_topi(cx: &mut Ctx, dhaka: bool) {
    let r = cx.r();
    let col = Rgb::hex(&cx.a.accessory_color);
    let sh = cx.head.shape;
    let chibi = cx.a.style == AvatarStyle::Chibi;
    let band_lat = if chibi { 15f32 } else { 22.0 }.to_radians();
    let band_r = if chibi { 1.09 } else { 1.05 };
    const N: usize = 40;
    let lons: Vec<f32> = (0..N).map(|i| i as f32 / N as f32 * 2.0 * PI).collect();
    let base: Vec<Vec3> = lons.iter().map(|&lon| sh.sphere_point(lon, band_lat, band_r)).collect();
    // Taller at the front, so from the front the crown reads as an arc.
    let height = |lon: f32| if chibi { 0.84 + 0.16 * lon.cos() } else { 0.74 + 0.14 * lon.cos() };
    // Walls flare a little, then roll over into a soft domed top.
    let flare = |v: f32| 1.0 + 0.05 * v - 0.16 * smoothstep(0.78, 1.0, v).powi(2);
    let wall = |i: usize, v: f32| -> Vec3 {
        let b = base[i];
        let k = flare(v);
        Vec3::new(b.x * k, b.y - height(lons[i]) * v, b.z * k)
    };
    let top: Vec<Vec3> = (0..N).map(|i| wall(i, 1.0)).collect();
    let top_c = top.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, p| a + *p) * (1.0 / N as f32) + Vec3::new(0.0, -0.06, 0.0);
    // How much the cap's wall faces the camera at a point (rotated normal z).
    let m = cx.head.m;
    let facing = move |v: Vec3| {
        let n = Vec3::new(v.x / sh.rx, 0.0, v.z / sh.rz).norm();
        m[2][0] * n.x + m[2][1] * n.y + m[2][2] * n.z
    };
    // The outline of the cap. The lower back of the wall is hidden behind the head (it would
    // otherwise show as a brim when looking up), so only the walls facing the camera count
    // there; the rolled-over top counts all round.
    let mut pts: Vec<Vec2> = Vec::new();
    for v in [0.0f32, 0.3, 0.6, 0.8, 0.9, 0.96, 1.0] {
        for i in 0..N {
            let p = wall(i, v);
            if v >= 0.8 || facing(p) > -0.12 {
                pts.push(cx.head.proj(p));
            }
        }
    }
    pts.push(cx.head.proj(top_c));
    let hull = convex_hull(pts);
    // A plain polygon: the hull is dense, and a spline would overshoot at the band corners.
    let Some(body) = polygon(&hull) else { return };
    // Lit from the upper left like the head.
    let (lo, hi) = super::bounds(&hull).unwrap_or((cx.head.c, cx.head.c));
    let fabric = col;
    let paint = linear(Vec2::new(lo.x, lo.y), Vec2::new(hi.x, hi.y), &[(0.0, fabric.mix(WHITE, 0.2), 1.0), (0.4, fabric.mix(WHITE, 0.07), 1.0), (1.0, fabric.shade(0.72), 1.0)]);
    cx.mask.clear();
    cx.mask.fill_path(&body, FillRule::Winding, true, Transform::identity());
    // Nothing of the cap shows below the front edge of its band: when looking up, the hull
    // spans the band's far side too, and the forehead is in front of that.
    let front: Vec<Vec2> = (N / 2..N).chain(0..N / 2).filter(|&i| facing(base[i]) > -0.12).map(|i| cx.head.proj(base[i])).collect();
    if front.len() >= 2 {
        let up = cx.head.up();
        let right = up.perp();
        let (first, last) = (front[0] - right * (r * 0.4), front[front.len() - 1] + right * (r * 0.4));
        let mut region = vec![first + up * (r * 4.0), first];
        region.extend(front.iter().copied());
        region.extend([last, last + up * (r * 4.0)]);
        if let Some(path) = polygon(&region) {
            cx.mask.intersect_path(&path, FillRule::Winding, true, Transform::identity());
        }
    }
    cx.fill(Some(body.clone()), &paint, true);
    // The top, when the head tips toward the camera.
    let up_z = cx.head.rot(Vec3::new(0.0, -1.0, 0.0)).z;
    if up_z > 0.02 {
        let lid: Vec<Vec2> = top.iter().map(|v| cx.head.proj(*v)).collect();
        cx.fill(smooth_closed(&lid), &solid(fabric.mix(WHITE, 0.14), smoothstep(0.02, 0.3, up_z)), true);
    }
    if dhaka {
        let rows = 6;
        for row in 0..rows {
            let v = (row as f32 + 0.5) / rows as f32 * 0.9;
            // Woven stripe between motif rows.
            let stripe: Vec<Vec2> = (0..=N).filter_map(|i| {
                let p = wall(i % N, v + 0.45 / rows as f32);
                (facing(p) > 0.0).then(|| cx.head.proj(p))
            })
            .collect();
            if stripe.len() > 1 && row + 1 < rows {
                cx.stroke_masked(polygon(&stripe), DHAKA[(row + 4) % 6], 0.85, r * 0.014);
            }
            for i in 0..N {
                let j = (i as f32 + if row % 2 == 1 { 0.5 } else { 0.0 }) / N as f32 * 2.0 * PI;
                let b = sh.sphere_point(j, band_lat, band_r + 0.005);
                let k = flare(v);
                let p = Vec3::new(b.x * k, b.y - height(j) * v, b.z * k);
                let fz = facing(p);
                if fz < 0.08 {
                    continue;
                }
                let t = Vec3::new(sh.rx * j.cos(), 0.0, -sh.rz * j.sin()).norm() * 0.055;
                let u = Vec3::new(0.0, -0.05, 0.0);
                let c = cx.head.proj(p);
                let corner = |q: Vec3| cx.head.proj(p + q);
                let alpha = smoothstep(0.08, 0.3, fz);
                let diamond = [corner(t), corner(u), corner(t * -1.0), corner(u * -1.0)];
                cx.fill(polygon(&diamond), &solid(DHAKA[(row * 2 + i) % 6], alpha), true);
                let dot = r * 0.012;
                cx.fill(PathBuilder::from_circle(c.x, c.y, dot), &solid(DHAKA[(row * 2 + i + 3) % 6], alpha), true);
            }
        }
    }
    // Soft sheen up the front, and the stitched band along the bottom edge.
    let glow_at = cx.head.proj(wall(N * 7 / 8, 0.62));
    let glow = radial(glow_at, r * 0.55, &[(0.0, WHITE, if dhaka { 0.1 } else { 0.16 }), (1.0, WHITE, 0.0)]);
    cx.fill(PathBuilder::from_circle(glow_at.x, glow_at.y, r * 0.55), &glow, true);
    let mut run: Vec<Vec2> = Vec::new();
    let mut runs: Vec<Vec<Vec2>> = Vec::new();
    for i in 0..=N {
        let p = wall(i % N, 0.0);
        if facing(p) > -0.05 {
            run.push(cx.head.proj(p));
        } else if !run.is_empty() {
            runs.push(std::mem::take(&mut run));
        }
    }
    runs.push(run);
    for run in runs.into_iter().filter(|r| r.len() > 1) {
        cx.stroke_masked(smooth_open(&run), fabric.shade(0.6).mix(INK, 0.3), 0.8, r * 0.022);
    }
    cx.stroke_masked(Some(body), fabric.shade(0.5).mix(INK, 0.5), 0.9, (cx.outline).max(r * 0.012));
}

fn draw_glasses(cx: &mut Ctx) {
    let a = cx.a;
    if a.glasses == Glasses::None {
        return;
    }
    let l = layout(a);
    let r = cx.r();
    let col = Rgb::hex(&a.accessory_color);
    let mut inner_pts = vec![];
    for s in [-1.0f32, 1.0] {
        let (x, y) = (s * l.eye_x, l.eye_y);
        let fv = vis(cx.head.facing(x, y) + 0.25);
        if fv <= 0.0 {
            continue;
        }
        let f = cx.head.frame(x, y, 0.06, l.eye_w);
        let f = if s < 0.0 { f.mirrored() } else { f };
        let ring = match a.glasses {
            Glasses::Round => f.ellipse(0.05, 0.05, 1.35, 1.25),
            _ => f.map(&[(-1.3, -0.9), (1.45, -1.0), (1.4, 0.85), (-1.2, 1.0)]),
        };
        if a.glasses == Glasses::Sunglasses {
            let c = f.at(0.0, 0.0);
            let paint = linear(c - f.ay * 1.2, c + f.ay * 1.2, &[(0.0, Rgb(0.05, 0.05, 0.08), 0.95 * fv), (1.0, Rgb(0.2, 0.22, 0.3), 0.9 * fv)]);
            cx.fill(smooth_closed(&ring), &paint, false);
            let streak = f.map(&[(-0.8, -0.3), (-0.3, -0.75)]);
            cx.stroke(polygon(&streak), WHITE, 0.4 * fv, r * 0.02);
        } else {
            cx.fill(smooth_closed(&ring), &solid(WHITE, 0.08 * fv), false);
        }
        let make = |pts: &[Vec2]| if a.glasses == Glasses::Round { smooth_closed(pts) } else { polygon(pts) };
        cx.stroke(make(&ring), col, fv, r * 0.028);
        inner_pts.push(f.at(-1.3, -0.15));
        // Temple arm toward the ear.
        let arm_end = cx.head.proj_wrapped(cx.head.shape.ring_point(s * 1.45, l.eye_y, 1.02, 0.0).unwrap_or(Vec3::new(s * 0.7, l.eye_y, 0.0)));
        cx.stroke(polygon(&[f.at(1.4, -0.4), arm_end]), col, fv * 0.9, r * 0.022);
    }
    if inner_pts.len() == 2 {
        let mid = inner_pts[0].mid(inner_pts[1]) + cx.head.up() * (r * 0.02);
        cx.stroke(smooth_open(&[inner_pts[0], mid, inner_pts[1]]), col, 1.0, r * 0.024);
    }
}

/// Where the avatar's eye-line center lands relative to its head origin (head units, y
/// down) at the given rotation. Face placement uses it to pin the avatar's eyes onto the
/// user's eyes however the head is turned.
pub fn eye_anchor(a: &Avatar, yaw: f32, pitch: f32, roll: f32) -> Vec2 {
    let l = layout(a);
    let h = Head::new(Shape::for_avatar(a), &AvatarPose { yaw, pitch, roll, center: Vec2::ZERO, radius: 1.0 });
    h.proj(h.surf(0.0, l.eye_y))
}

// ------------------------------------------------------------------ thumbnails

/// A still portrait (slight smile, head turned by `yaw`) as PNG bytes, for the avatar picker
/// and editor.
pub fn thumbnail_png(a: &Avatar, size: u32, yaw: f32) -> Option<Vec<u8>> {
    let size = size.clamp(48, 640);
    let yaw = if yaw.is_finite() { yaw.clamp(-1.0, 1.0) } else { 0.0 };
    let mut r = AvatarRenderer::new();
    let pose = AvatarPose { yaw, pitch: 0.04, roll: 0.0, center: Vec2::new(size as f32 * 0.5, size as f32 * 0.44), radius: size as f32 * 0.25 };
    let e = Expression { smile: 0.35, ..Default::default() };
    let opts = RenderOptions { placement: AvatarPlacement::Character, outlines: false, overlays: false, mirror: false, time: 0.0 };
    let (frame, _) = r.render(a, pose, e, &opts, size, size, None)?;
    let mut rgba = frame.data;
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(&rgba, size, size, image::ExtendedColorType::Rgba8).ok()?;
    Some(png)
}

use image::ImageEncoder;

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(w: u32, h: u32, yaw: f32) -> AvatarPose {
        AvatarPose { yaw, pitch: 0.0, roll: 0.0, center: Vec2::new(w as f32 / 2.0, h as f32 * 0.42), radius: h as f32 * 0.22 }
    }

    fn opts() -> RenderOptions {
        RenderOptions { placement: AvatarPlacement::Character, outlines: false, overlays: false, mirror: false, time: 0.0 }
    }

    #[test]
    fn every_preset_renders() {
        let mut r = AvatarRenderer::new();
        for a in presets() {
            let (f, cov) = r.render(&a, pose(320, 240, 0.3), Expression::default(), &opts(), 320, 240, None).expect(&a.id);
            assert_eq!(f.data.len(), 320 * 240 * 4);
            // The head center is covered by the avatar; the top corner is backdrop.
            let c = (240 / 2 * 320 + 160) as usize;
            assert!(cov[c] > 200, "{}: head not drawn", a.id);
            assert_eq!(cov[0], 0, "{}: corner should be backdrop", a.id);
        }
    }

    #[test]
    fn face_shape_changes_the_head_and_features() {
        let base = resolve("preset:nova").unwrap();
        let k = |shape: FaceShape| Avatar { shape, ..base.clone() };
        let wide = k(FaceShape { width: 1.0, ..Default::default() });
        let long = k(FaceShape { length: 1.0, ..Default::default() });
        assert!(Shape::for_avatar(&wide).rx > Shape::for_avatar(&base).rx);
        assert!(Shape::for_avatar(&long).chin_y > Shape::for_avatar(&base).chin_y);
        // A longer face carries the mouth down with the chin.
        assert!(layout(&long).mouth_y > layout(&base).mouth_y);
        // Extreme settings keep the mouth above the chin and below the nose.
        for v in [-1.0f32, 1.0] {
            let a = k(FaceShape { width: v, length: v, jaw: v, chin: v, eye_spacing: v, eye_height: v, brow_height: v, nose_length: -v, mouth_height: v, mouth_width: v });
            let (l, sh) = (layout(&a), Shape::for_avatar(&a));
            assert!(l.mouth_y < sh.chin_y - 0.15 && l.mouth_y > l.nose_y + 0.1, "{v}");
            let mut r = AvatarRenderer::new();
            assert!(r.render(&a, pose(320, 240, 0.3), Expression::default(), &opts(), 320, 240, None).is_some());
        }
        // Characters keep their own heads.
        let cat = resolve("preset:mochi").unwrap();
        let shaped = Avatar { shape: FaceShape { width: 1.0, ..Default::default() }, ..cat.clone() };
        assert_eq!(Shape::for_avatar(&shaped).rx, Shape::for_avatar(&cat).rx);
        // Avatars saved before face shapes existed load with none; bad numbers are clamped.
        let old: Avatar = serde_json::from_str(r##"{"name":"Old","skin":"#c68a62"}"##).unwrap();
        assert_eq!(old.shape, FaceShape::default());
        let bad = Avatar { shape: FaceShape { width: 7.0, jaw: f32::NAN, ..Default::default() }, ..base }.sanitized();
        assert_eq!((bad.shape.width, bad.shape.jaw), (1.0, 0.0));
    }

    #[test]
    fn presets_have_unique_ids_and_categories() {
        let p = presets();
        let mut ids: Vec<_> = p.iter().map(|a| a.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), p.len());
        for m in [FaceMode::Avatar3d, FaceMode::Anime, FaceMode::Character] {
            assert!(p.iter().filter(|a| a.category() == m).count() >= 4, "{m:?}");
        }
        assert!(resolve("preset:sakura").is_some());
        assert!(resolve("preset:nope").is_none());
        assert!(resolve("custom:../../etc").is_none());
    }

    fn diff(a: &Frame, b: &Frame) -> f64 {
        a.data.iter().zip(&b.data).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as f64).sum::<f64>() / a.data.len() as f64
    }

    #[test]
    fn expression_and_pose_change_the_picture() {
        let a = resolve("preset:nova").unwrap();
        let mut r = AvatarRenderer::new();
        let (w, h) = (320, 240);
        let base = r.render(&a, pose(w, h, 0.0), Expression::default(), &opts(), w, h, None).unwrap().0;
        let open = r.render(&a, pose(w, h, 0.0), Expression { mouth_open: 1.0, ..Default::default() }, &opts(), w, h, None).unwrap().0;
        let blink = r.render(&a, pose(w, h, 0.0), Expression { blink_a: 1.0, blink_b: 1.0, ..Default::default() }, &opts(), w, h, None).unwrap().0;
        let turned = r.render(&a, pose(w, h, 0.5), Expression::default(), &opts(), w, h, None).unwrap().0;
        assert!(diff(&base, &open) > 0.05, "mouth");
        assert!(diff(&base, &blink) > 0.03, "blink");
        assert!(diff(&base, &turned) > 0.5, "yaw");
        // Rendering is deterministic.
        let again = r.render(&a, pose(w, h, 0.0), Expression::default(), &opts(), w, h, None).unwrap().0;
        assert_eq!(diff(&base, &again), 0.0);
    }

    #[test]
    fn yaw_moves_the_nose_toward_the_turn() {
        let shape = Shape::for_avatar(&Avatar::default());
        let left = Head::new(shape, &AvatarPose { yaw: -0.5, pitch: 0.0, roll: 0.0, center: Vec2::new(0.0, 0.0), radius: 100.0 });
        let right = Head::new(shape, &AvatarPose { yaw: 0.5, pitch: 0.0, roll: 0.0, center: Vec2::new(0.0, 0.0), radius: 100.0 });
        let nose = |h: &Head| h.proj(h.surf(0.0, 0.43) + Vec3::new(0.0, 0.0, 0.12));
        assert!(nose(&right).x > 20.0 && nose(&left).x < -20.0);
        let down = Head::new(shape, &AvatarPose { yaw: 0.0, pitch: 0.4, roll: 0.0, center: Vec2::new(0.0, 0.0), radius: 100.0 });
        let level = Head::new(shape, &AvatarPose { yaw: 0.0, pitch: 0.0, roll: 0.0, center: Vec2::new(0.0, 0.0), radius: 100.0 });
        assert!(nose(&down).y > nose(&level).y + 10.0, "pitch down moves the nose down");
        // Turning toward image-right shows more of the image-left side of the face.
        assert!(right.facing(-0.5, 0.1) > right.facing(0.5, 0.1));
    }

    #[test]
    fn face_placement_keeps_the_camera_around_the_head() {
        let a = resolve("preset:atlas").unwrap();
        let (w, h) = (160u32, 120u32);
        let cam = Frame::new(w, h, [10u8, 200, 30, 255].repeat((w * h) as usize));
        let mut r = AvatarRenderer::new();
        let o = RenderOptions { placement: AvatarPlacement::Face, ..opts() };
        let (f, cov) = r.render(&a, AvatarPose { radius: 30.0, ..pose(w, h, 0.0) }, Expression::default(), &o, w, h, Some(&cam)).unwrap();
        assert_eq!(&f.data[0..4], &[10, 200, 30, 255], "camera shows outside the head");
        assert_eq!(cov[0], 0);
        assert!(cov[(50 * w + 80) as usize] > 0);
    }

    #[test]
    fn sanitize_rejects_bad_values() {
        let a = Avatar { skin: "red".into(), eye_size: 9.0, name: "\u{7}".into(), ..Default::default() }.sanitized();
        assert_eq!(a.skin, Avatar::default().skin);
        assert_eq!(a.eye_size, 1.5);
        assert_eq!(a.name, "My avatar");
    }

    #[test]
    fn nepali_options_roundtrip_and_old_files_still_load() {
        let a = resolve("preset:aarav").unwrap();
        assert_eq!(a.category(), FaceMode::Avatar3d);
        let j = serde_json::to_string(&a).unwrap();
        for k in [r#""style":"chibi""#, r#""headwear":"topi""#, r#""outfit":"daura""#, r#""scarf":"plaid""#, r#""scarfColor":"#] {
            assert!(j.contains(k), "{k} in {j}");
        }
        let d = Avatar { headwear: Headwear::DhakaTopi, scarf: Scarf::Dhaka, ..a.clone() };
        assert!(serde_json::to_string(&d).unwrap().contains(r#""headwear":"dhakaTopi""#));
        assert_eq!(serde_json::from_str::<Avatar>(&serde_json::to_string(&d).unwrap()).unwrap(), d);
        // Files saved before scarves existed load without one.
        let old: Avatar = serde_json::from_str(r#"{"id":"custom:abc","name":"Old","outfit":"suit"}"#).unwrap();
        assert_eq!((old.scarf, old.scarf_color.as_str()), (Scarf::None, "#7a4632"));
        let bad = Avatar { scarf_color: "plaid".into(), ..a }.sanitized();
        assert_eq!(bad.scarf_color, Avatar::default().scarf_color);
    }

    #[test]
    fn backdrop_picture_shows_behind_the_character() {
        let (w, h) = (200u32, 200u32);
        let id = "bg-00000000000000ff.jpg";
        let a = Avatar { backdrop_image: Some(id.into()), ..resolve("preset:aarav").unwrap() };
        assert!(serde_json::to_string(&a).unwrap().contains(r#""backdropImage":"bg-00000000000000ff.jpg""#));
        let mut r = AvatarRenderer::new();
        // A magenta picture, as if loaded from the library and fitted to the frame.
        let pic: Vec<u8> = (0..w * h).flat_map(|_| [200u8, 10, 220, 255]).collect();
        r.backdrop = Some(BackdropCache { id: id.into(), frame: 0, flip: false, w, h, blur: 0.0, dim: 0.0, data: std::sync::Arc::new(pic) });
        let p = pose(w, h, 0.0);
        let (f, cov) = r.render(&a, p, Expression::default(), &opts(), w, h, None).unwrap();
        assert_eq!(cov[0], 0);
        assert_eq!(&f.data[..3], &[200, 10, 220], "the corner shows the picture");
        // A mirrored camera needs the picture pre-flipped: the unflipped one is not reused
        // (and with no such file in the library, the color backdrop shows instead).
        let mirrored = RenderOptions { mirror: true, ..opts() };
        let (f, _) = r.render(&a, p, Expression::default(), &mirrored, w, h, None).unwrap();
        assert_ne!(&f.data[..3], &[200, 10, 220], "unflipped picture reused for a mirrored camera");
        let flipped: Vec<u8> = (0..w * h).flat_map(|_| [10u8, 200, 30, 255]).collect();
        r.backdrop = Some(BackdropCache { id: id.into(), frame: 0, flip: true, w, h, blur: 0.0, dim: 0.0, data: std::sync::Arc::new(flipped) });
        let (f, _) = r.render(&a, p, Expression::default(), &mirrored, w, h, None).unwrap();
        assert_eq!(&f.data[..3], &[10, 200, 30], "the flipped picture shows when mirrored");
        let mid = ((h / 2 * w + w / 2) * 4) as usize;
        assert_ne!(&f.data[mid..mid + 3], &[200, 10, 220], "the face covers it");
        // A picture that isn't in the library: the backdrop color shows instead.
        let gone = Avatar { backdrop_image: Some("bg-0000000000000abc.jpg".into()), ..a.clone() };
        let (f, _) = r.render(&gone, p, Expression::default(), &opts(), w, h, None).unwrap();
        assert_ne!(&f.data[..3], &[200, 10, 220]);
        // Ids that could reach outside the library are dropped.
        for bad in ["../secret.jpg", "/etc/passwd", "bg-x/../../y.jpg"] {
            assert_eq!(Avatar { backdrop_image: Some(bad.into()), ..a.clone() }.sanitized().backdrop_image, None, "{bad}");
        }
        assert_eq!(a.clone().sanitized().backdrop_image.as_deref(), Some(id));
        // Older files have no picture.
        let old: Avatar = serde_json::from_str(r#"{"id":"custom:abc","name":"Old"}"#).unwrap();
        assert_eq!(old.backdrop_image, None);
    }

    #[test]
    fn backdrop_blur_and_dim() {
        let (w, h) = (320u32, 180u32);
        // Black and white stripes 4 px wide.
        let stripes: Vec<u8> = (0..w * h).flat_map(|i| if (i % w) / 4 % 2 == 0 { [0u8, 0, 0, 255] } else { [255, 255, 255, 255] }).collect();
        let spread = |px: &[u8]| {
            let row = &px[(h / 2 * w * 4) as usize..((h / 2 + 1) * w * 4) as usize];
            // Away from the edges (the first stripe is black, so the border reads darker).
            let v: Vec<u8> = row.chunks_exact(4).map(|p| p[1]).skip(w as usize / 5).take(w as usize * 3 / 5).collect();
            (*v.iter().max().unwrap() as i32 - *v.iter().min().unwrap() as i32, v.iter().map(|&x| x as u32).sum::<u32>() / v.len() as u32)
        };
        let mut rs = fast_image_resize::Resizer::new();
        let mut none = stripes.clone();
        blur_bgra(&mut rs, &mut none, w, h, 0.0);
        assert_eq!(none, stripes, "no blur leaves the picture alone");
        let mut soft = stripes.clone();
        blur_bgra(&mut rs, &mut soft, w, h, 1.0);
        let (range, mean) = spread(&soft);
        assert!(range < 40, "stripes are blurred into gray: {range}");
        assert!((100..155).contains(&mean), "brightness kept: {mean}");
        let mut dark = stripes.clone();
        dim_bgra(&mut dark, 1.0);
        assert!((49..=52).contains(&spread(&dark).0), "full dim keeps a fifth");
        assert_eq!(dark[3], 255, "alpha untouched");
        // Settings are kept within range.
        let a = Avatar { backdrop_blur: 3.0, backdrop_dim: f32::NAN, ..Avatar::default() }.sanitized();
        assert_eq!((a.backdrop_blur, a.backdrop_dim), (1.0, 0.0));
        let j = serde_json::to_string(&Avatar { backdrop_blur: 0.5, ..Avatar::default() }).unwrap();
        assert!(j.contains(r#""backdropBlur":0.5"#) && j.contains(r#""backdropDim":0.0"#), "{j}");
    }

    #[test]
    fn topi_sits_on_the_head_and_ears_show() {
        let a = resolve("preset:aarav").unwrap();
        let bare = Avatar { headwear: Headwear::None, ..a.clone() };
        let (w, h) = (400u32, 400u32);
        let mut r = AvatarRenderer::new();
        let p = AvatarPose { radius: 100.0, center: Vec2::new(200.0, 220.0), ..pose(w, h, 0.0) };
        let at = |f: &Frame, x: f32, y: f32| {
            let i = ((y as u32 * w + x as u32) * 4) as usize;
            [f.data[i], f.data[i + 1], f.data[i + 2]]
        };
        let (with, cov) = r.render(&a, p, Expression::default(), &opts(), w, h, None).unwrap();
        let (without, cov0) = r.render(&bare, p, Expression::default(), &opts(), w, h, None).unwrap();
        // Above the crown: cap, not backdrop.
        let crown = (200.0, 220.0 - 1.22 * 100.0);
        assert!(cov[(crown.1 as u32 * w + crown.0 as u32) as usize] > 200);
        assert_eq!(cov0[(crown.1 as u32 * w + crown.0 as u32) as usize], 0);
        assert!(at(&with, crown.0, crown.1).iter().all(|&c| c < 90), "black topi: {:?}", at(&with, crown.0, crown.1));
        // Ears stick out past the cheeks at eye level.
        for x in [200.0 - 1.05 * 100.0, 200.0 + 1.05 * 100.0] {
            assert!(cov0[((220 + 20) * w + x as u32) as usize] > 200, "ear at x {x}");
        }
        let _ = without;
        // Looking up, the forehead under the band is skin, not cap.
        let up = AvatarPose { pitch: -0.35, ..p };
        let (f, _) = r.render(&a, up, Expression::default(), &opts(), w, h, None).unwrap();
        let head = Head::new(Shape::for_avatar(&a), &up);
        let brow = head.proj(head.surf(0.0, -0.12));
        let px = at(&f, brow.x, brow.y);
        assert!(px[2] > 180 && px[1] > 140, "forehead shows under the cap: {px:?}");
    }

    #[test]
    fn thumbnail_is_png() {
        let png = thumbnail_png(&resolve("preset:kaito").unwrap(), 96, 0.2).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }
}
