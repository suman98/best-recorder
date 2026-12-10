//! User background images, used behind the canvas and to replace the webcam background.
//!
//! Imported pictures are decoded once, capped at 3840 px on the long side and stored as
//! `<data>/backgrounds/bg-<hash>.jpg`, so layouts keep working if the original file moves.
//! Layouts refer to them by that file name (the image id).

use crate::error::{AppError, AppResult};
use crate::frame::Frame;
use crate::storage;
use fast_image_resize as fr;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

const MAX_SIDE: u32 = 3840;
const CACHE_LIMIT: usize = 8;

/// Decoded images by id; `None` remembers a missing or broken file so it isn't retried per frame.
static CACHE: LazyLock<Mutex<HashMap<String, Option<Arc<Frame>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn dir() -> PathBuf {
    storage::base_dir().join("backgrounds")
}

/// Ids are file names we generated; anything else is rejected so an id can't escape the folder.
fn valid_id(id: &str) -> bool {
    id.len() <= 64 && id.starts_with("bg-") && id.ends_with(".jpg") && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && !id.contains("..")
}

fn path_of(id: &str) -> AppResult<PathBuf> {
    if !valid_id(id) {
        return Err(AppError::msg(format!("invalid background id: {id}")));
    }
    Ok(dir().join(id))
}

/// Decode `path`, normalise it and store it. Returns the new image id.
pub fn import(path: &Path) -> AppResult<String> {
    let id = import_to(&dir(), path)?;
    CACHE.lock().remove(&id);
    Ok(id)
}

fn import_to(folder: &Path, path: &Path) -> AppResult<String> {
    let img = image::open(path).map_err(|e| AppError::msg(format!("Couldn't open that image: {e}")))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w < 16 || h < 16 {
        return Err(AppError::msg("That image is too small to use as a background."));
    }
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    let s = (MAX_SIDE as f64 / w.max(h) as f64).min(1.0);
    let (tw, th) = (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1));
    if (tw, th) != (w, h) {
        let src = fr::images::ImageRef::new(w, h, &bgra, fr::PixelType::U8x4).map_err(|e| AppError::msg(e.to_string()))?;
        let mut dst = fr::images::Image::new(tw, th, fr::PixelType::U8x4);
        let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Lanczos3)).use_alpha(false);
        fr::Resizer::new().resize(&src, &mut dst, &opts).map_err(|e| AppError::msg(e.to_string()))?;
        bgra = dst.into_vec();
    }
    let jpg = crate::recorder::encode_jpeg(&bgra, tw, th, 90).ok_or_else(|| AppError::msg("Couldn't encode the image."))?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    jpg.hash(&mut hasher);
    let id = format!("bg-{:016x}.jpg", hasher.finish());
    std::fs::create_dir_all(folder)?;
    std::fs::write(folder.join(&id), &jpg)?;
    Ok(id)
}

/// Imported image ids, newest first.
pub fn list() -> Vec<String> {
    list_in(&dir())
}

fn list_in(folder: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut items: Vec<(std::time::SystemTime, String)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            valid_id(&name).then(|| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), name))
        })
        .collect();
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().map(|(_, n)| n).collect()
}

pub fn remove(id: &str) -> AppResult<()> {
    let p = path_of(id)?;
    if p.exists() {
        std::fs::remove_file(p)?;
    }
    CACHE.lock().remove(id);
    Ok(())
}

/// Decoded BGRA image for `id`, cached. Cheap to call every frame.
pub fn load(id: &str) -> Option<Arc<Frame>> {
    if let Some(hit) = CACHE.lock().get(id) {
        return hit.clone();
    }
    let frame = path_of(id).ok().and_then(|p| decode(&p));
    if frame.is_none() {
        log::warn!("background image unavailable: {id}");
    }
    let mut cache = CACHE.lock();
    if cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(id.to_string(), frame.clone());
    frame
}

fn decode(path: &Path) -> Option<Arc<Frame>> {
    let rgba = image::open(path).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut data = rgba.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Some(Arc::new(Frame::new(w, h, data)))
}

/// Cover-fit `src` into a `w`×`h` BGRA buffer (crop to the target aspect, then scale),
/// optionally flipped horizontally.
pub fn cover(resizer: &mut fr::Resizer, src: &Frame, w: u32, h: u32, flip: bool) -> Option<Vec<u8>> {
    let (fw, fh) = (src.width as f64, src.height as f64);
    let target = w as f64 / h as f64;
    let (cx, cy, cw, ch) = if fw / fh > target {
        let nw = fh * target;
        ((fw - nw) / 2.0, 0.0, nw, fh)
    } else {
        let nh = fw / target;
        (0.0, (fh - nh) / 2.0, fw, nh)
    };
    let img = fr::images::ImageRef::new(src.width, src.height, &src.data, fr::PixelType::U8x4).ok()?;
    let mut dst = fr::images::Image::new(w, h, fr::PixelType::U8x4);
    let opts = fr::ResizeOptions::new()
        .resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear))
        .use_alpha(false)
        .crop(cx, cy, cw, ch);
    resizer.resize(&img, &mut dst, &opts).ok()?;
    let mut out = dst.into_vec();
    if flip {
        let row = w as usize * 4;
        for line in out.chunks_exact_mut(row) {
            for x in 0..w as usize / 2 {
                let (a, b) = (x * 4, (w as usize - 1 - x) * 4);
                for c in 0..4 {
                    line.swap(a + c, b + c);
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_cannot_escape_the_folder() {
        assert!(valid_id("bg-0123456789abcdef.jpg"));
        assert!(!valid_id("../secret.jpg"));
        assert!(!valid_id("bg-/../../x.jpg"));
        assert!(!valid_id("photo.png"));
    }

    #[test]
    fn cover_crops_to_aspect_and_flips() {
        // 4x2 image: left half red, right half blue (BGRA).
        let mut data = Vec::new();
        for _y in 0..2 {
            for x in 0..4 {
                data.extend_from_slice(if x < 2 { &[0, 0, 255, 255] } else { &[255, 0, 0, 255] });
            }
        }
        let src = Frame::new(4, 2, data);
        let mut r = fr::Resizer::new();
        let out = cover(&mut r, &src, 4, 2, false).unwrap();
        assert_eq!(&out[0..4], &[0, 0, 255, 255]);
        let flipped = cover(&mut r, &src, 4, 2, true).unwrap();
        assert_eq!(&flipped[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn import_round_trip() {
        let tmp = std::env::temp_dir().join(format!("mero-bg-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let png = tmp.join("in.png");
        image::RgbaImage::from_pixel(64, 32, image::Rgba([10, 200, 30, 255])).save(&png).unwrap();
        let id = import_to(&tmp, &png).unwrap();
        assert!(valid_id(&id));
        assert_eq!(list_in(&tmp), vec![id.clone()]);
        let f = decode(&tmp.join(&id)).unwrap();
        assert_eq!((f.width, f.height), (64, 32));
        // Stored as BGRA: green stays dominant.
        assert!(f.data[1] > 150 && f.data[0] < 80 && f.data[2] < 80);
        assert!(image::open(tmp.join("not-there.jpg")).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }
}
