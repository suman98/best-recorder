//! User background images, used behind the canvas, behind avatars and to replace the webcam
//! background.
//!
//! Still pictures are decoded once, capped at 3840 px on the long side and stored as
//! `<data>/backgrounds/bg-<hash>.jpg`. Animated GIFs are copied as they are to
//! `bg-<hash>.gif` and play in a loop: when loaded, every frame is decoded (scaled down to
//! [`ANIM_MAX_SIDE`] and within [`ANIM_BUDGET`] bytes) and the frame shown is picked by time.
//! Layouts keep working if the original file moves; they refer to the stored file name (the
//! image id).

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
/// Decoded bytes kept in the cache before older pictures are dropped.
const CACHE_BYTES: usize = 768 << 20;
/// Long side of decoded GIF frames: backgrounds are usually blurred, dimmed or small.
pub const ANIM_MAX_SIDE: u32 = 1280;
/// Decoded bytes per GIF; frames past it are dropped (the loop gets shorter).
pub const ANIM_BUDGET: usize = 320 << 20;
/// Largest GIF file accepted.
const ANIM_MAX_FILE: u64 = 64 << 20;

/// A decoded picture: one frame, or a looping animation.
pub struct Picture {
    /// Frames with the time (seconds from the loop start) at which each one ends.
    frames: Vec<(Arc<Frame>, f64)>,
    bytes: usize,
}

impl Picture {
    fn still(f: Frame) -> Self {
        let bytes = f.data.len();
        Self { frames: vec![(Arc::new(f), f64::INFINITY)], bytes }
    }
    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }
    /// Loop length in seconds (0 for a still picture).
    pub fn duration(&self) -> f64 {
        if self.animated() {
            self.frames.last().map_or(0.0, |f| f.1)
        } else {
            0.0
        }
    }
    /// The frame showing `secs` into the loop.
    pub fn at(&self, secs: f64) -> &Arc<Frame> {
        let total = self.duration();
        if total <= 0.0 || !secs.is_finite() {
            return &self.frames[0].0;
        }
        let t = secs.rem_euclid(total);
        let i = self.frames.partition_point(|f| f.1 <= t).min(self.frames.len() - 1);
        &self.frames[i].0
    }
}

enum Entry {
    /// Being decoded on a worker thread (large GIFs take a moment).
    Loading,
    /// `None` remembers a missing or broken file so it isn't retried per frame.
    Ready(Option<Arc<Picture>>),
}

static CACHE: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Animations play from here, so every view of a GIF (canvas, camera, avatar) is in step.
static EPOCH: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);

fn is_animated_id(id: &str) -> bool {
    id.ends_with(".gif")
}

pub fn dir() -> PathBuf {
    storage::base_dir().join("backgrounds")
}

/// Ids are file names we generated; anything else is rejected so an id can't escape the folder.
pub fn valid_id(id: &str) -> bool {
    id.len() <= 64 && id.starts_with("bg-") && (id.ends_with(".jpg") || id.ends_with(".gif")) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && !id.contains("..")
}

fn path_of(id: &str) -> AppResult<PathBuf> {
    if !valid_id(id) {
        return Err(AppError::msg(format!("invalid background id: {id}")));
    }
    Ok(dir().join(id))
}

/// Decode `path`, normalise it and store it. Returns the new image id.
pub fn import(path: &Path) -> AppResult<String> {
    let (id, picture) = import_to(&dir(), path)?;
    remember_import(&id, picture);
    Ok(id)
}

/// Cache what an import already decoded (an animation, so it plays at once). A still picture
/// comes back undecoded: drop any stale entry so the next `load` decodes the new file, rather
/// than caching `None`, which means "missing file" and would hide the picture until restart.
fn remember_import(id: &str, picture: Option<Picture>) {
    match picture {
        Some(p) => store(id, Some(Arc::new(p))),
        None => {
            CACHE.lock().remove(id);
        }
    }
}

/// Whether `path` is a GIF with more than one frame.
fn is_animated_gif(path: &Path) -> bool {
    use image::AnimationDecoder;
    let mut magic = [0u8; 6];
    let ok = std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic)).is_ok();
    if !ok || !magic.starts_with(b"GIF8") {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else { return false };
    let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file)) else { return false };
    dec.into_frames().take(2).filter(|f| f.is_ok()).count() > 1
}

fn import_to(folder: &Path, path: &Path) -> AppResult<(String, Option<Picture>)> {
    if is_animated_gif(path) {
        let len = std::fs::metadata(path)?.len();
        if len > ANIM_MAX_FILE {
            return Err(AppError::msg(format!("That GIF is too large ({} MB). Use one under {} MB.", len >> 20, ANIM_MAX_FILE >> 20)));
        }
        let picture = decode_gif(path).ok_or_else(|| AppError::msg("Couldn't read that GIF."))?;
        let first = picture.at(0.0);
        if first.width < 16 || first.height < 16 {
            return Err(AppError::msg("That GIF is too small to use as a background."));
        }
        let bytes = std::fs::read(path)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        let id = format!("bg-{:016x}.gif", hasher.finish());
        std::fs::create_dir_all(folder)?;
        let tmp = folder.join(format!("{id}.tmp"));
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, folder.join(&id))?;
        return Ok((id, Some(picture)));
    }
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
    Ok((id, None))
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

/// Whether the picture is an animated GIF (from its id).
pub fn is_animated(id: &str) -> bool {
    valid_id(id) && is_animated_id(id)
}

pub fn remove(id: &str) -> AppResult<()> {
    let p = path_of(id)?;
    if p.exists() {
        std::fs::remove_file(p)?;
    }
    CACHE.lock().remove(id);
    Ok(())
}

/// The picture's frame for right now (BGRA), cached. Cheap to call every frame; GIFs
/// animate. Never blocks on a large GIF: while it decodes (in the background) this returns
/// `None` and callers show their fallback.
pub fn load(id: &str) -> Option<Arc<Frame>> {
    let secs = EPOCH.elapsed().as_secs_f64();
    picture(id, false).map(|p| p.at(secs).clone())
}

/// The picture's frame `secs` into its loop, decoding first if needed (blocks). For
/// re-rendering recordings, where the time is the video's.
pub fn load_at(id: &str, secs: f64) -> Option<Arc<Frame>> {
    picture(id, true).map(|p| p.at(secs).clone())
}

fn picture(id: &str, wait: bool) -> Option<Arc<Picture>> {
    let spawn = {
        let mut cache = CACHE.lock();
        match cache.get(id) {
            Some(Entry::Ready(p)) => return p.clone(),
            Some(Entry::Loading) if !wait => return None,
            Some(Entry::Loading) => false,
            None if !wait && is_animated_id(id) => {
                cache.insert(id.to_string(), Entry::Loading);
                true
            }
            None => false,
        }
    };
    if spawn {
        let owned = id.to_string();
        let started = std::thread::Builder::new().name("background-decode".into()).spawn(move || {
            let p = decode_id(&owned);
            store(&owned, p);
        });
        if started.is_err() {
            CACHE.lock().remove(id);
        }
        return None;
    }
    let p = decode_id(id);
    store(id, p.clone());
    p
}

fn decode_id(id: &str) -> Option<Arc<Picture>> {
    let p = path_of(id).ok().and_then(|p| if is_animated_id(id) { decode_gif(&p) } else { decode(&p).map(Picture::still) });
    if p.is_none() {
        log::warn!("background image unavailable: {id}");
    }
    p.map(Arc::new)
}

/// Put a decoded picture in the cache, dropping others when it holds too much.
fn store(id: &str, p: Option<Arc<Picture>>) {
    let mut cache = CACHE.lock();
    let bytes = |c: &HashMap<String, Entry>| c.values().map(|e| if let Entry::Ready(Some(p)) = e { p.bytes } else { 0 }).sum::<usize>();
    let incoming = p.as_ref().map_or(0, |p| p.bytes);
    if cache.len() >= CACHE_LIMIT || bytes(&cache) + incoming > CACHE_BYTES {
        cache.retain(|k, e| matches!(e, Entry::Loading) && k != id);
    }
    cache.insert(id.to_string(), Entry::Ready(p));
}

fn decode(path: &Path) -> Option<Frame> {
    let rgba = image::open(path).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut data = rgba.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Some(Frame::new(w, h, data))
}

/// Every frame of an animated GIF, scaled to fit [`ANIM_MAX_SIDE`], transparent pixels
/// flattened onto black. Stops at [`ANIM_BUDGET`] bytes.
fn decode_gif(path: &Path) -> Option<Picture> {
    use image::AnimationDecoder;
    let file = std::fs::File::open(path).ok()?;
    let dec = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(file)).ok()?;
    let mut resizer = fr::Resizer::new();
    let mut frames: Vec<(Arc<Frame>, f64)> = Vec::new();
    let (mut t, mut bytes) = (0.0f64, 0usize);
    for f in dec.into_frames() {
        let Ok(f) = f else { break };
        let (num, den) = f.delay().numer_denom_ms();
        let ms = num as f64 / den.max(1) as f64;
        // Like browsers: a delay under 20 ms means "as fast as possible", shown as 100 ms.
        let secs = if ms < 20.0 { 0.1 } else { ms / 1000.0 };
        let rgba = f.into_buffer();
        let (w, h) = rgba.dimensions();
        if w == 0 || h == 0 {
            continue;
        }
        let mut data = rgba.into_raw();
        for px in data.chunks_exact_mut(4) {
            let a = px[3] as u32;
            let (r, b) = (px[0], px[2]);
            px[0] = (b as u32 * a / 255) as u8;
            px[1] = (px[1] as u32 * a / 255) as u8;
            px[2] = (r as u32 * a / 255) as u8;
            px[3] = 255;
        }
        let s = (ANIM_MAX_SIDE as f64 / w.max(h) as f64).min(1.0);
        let (tw, th) = (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1));
        if (tw, th) != (w, h) {
            let src = fr::images::ImageRef::new(w, h, &data, fr::PixelType::U8x4).ok()?;
            let mut dst = fr::images::Image::new(tw, th, fr::PixelType::U8x4);
            let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
            resizer.resize(&src, &mut dst, &opts).ok()?;
            data = dst.into_vec();
        }
        if !frames.is_empty() && bytes + data.len() > ANIM_BUDGET {
            log::warn!("{}: GIF is too long to keep in memory; looping its first {} frames", path.display(), frames.len());
            break;
        }
        bytes += data.len();
        t += secs;
        frames.push((Arc::new(Frame::new(tw, th, data)), t));
    }
    (!frames.is_empty()).then_some(Picture { frames, bytes })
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

    /// A `w`×`h` GIF whose frames are solid colors, each shown for `delay_ms`.
    fn write_gif(path: &Path, w: u32, h: u32, colors: &[[u8; 3]], delay_ms: u32) {
        use image::codecs::gif::{GifEncoder, Repeat};
        let mut enc = GifEncoder::new(std::fs::File::create(path).unwrap());
        enc.set_repeat(Repeat::Infinite).unwrap();
        for c in colors {
            let img = image::RgbaImage::from_pixel(w, h, image::Rgba([c[0], c[1], c[2], 255]));
            enc.encode_frame(image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(delay_ms, 1))).unwrap();
        }
    }

    #[test]
    fn animated_gif_imports_and_plays_by_time() {
        let tmp = std::env::temp_dir().join(format!("mero-bg-gif-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let gif = tmp.join("in.gif");
        write_gif(&gif, 40, 20, &[[250, 0, 0], [0, 250, 0], [0, 0, 250]], 100);
        let (id, pic) = import_to(&tmp, &gif).unwrap();
        assert!(id.ends_with(".gif") && valid_id(&id), "{id}");
        assert_eq!(list_in(&tmp), vec![id.clone()]);
        let pic = pic.unwrap();
        assert!(pic.animated());
        assert!((pic.duration() - 0.3).abs() < 1e-6);
        // BGRA: red is byte 2, green 1, blue 0. Frames by time, looping.
        let dominant = |f: &Frame| (0..3).max_by_key(|&k| f.data[k]).unwrap();
        assert_eq!(dominant(pic.at(0.05)), 2);
        assert_eq!(dominant(pic.at(0.15)), 1);
        assert_eq!(dominant(pic.at(0.25)), 0);
        assert_eq!(dominant(pic.at(0.35)), 2, "loops");
        assert_eq!(dominant(pic.at(-0.05)), 0, "negative time wraps");
        // Decoding the stored copy gives the same animation.
        let again = decode_gif(&tmp.join(&id)).unwrap();
        assert_eq!(again.frames.len(), 3);
        // A one-frame GIF is a still picture, stored as JPEG.
        let still = tmp.join("still.gif");
        write_gif(&still, 40, 20, &[[0, 0, 250]], 100);
        let (sid, spic) = import_to(&tmp, &still).unwrap();
        assert!(sid.ends_with(".jpg") && spic.is_none());
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn big_gifs_are_scaled_down() {
        let tmp = std::env::temp_dir().join(format!("mero-bg-gifbig-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let gif = tmp.join("big.gif");
        write_gif(&gif, 2560, 400, &[[10, 10, 10], [200, 200, 200]], 50);
        let pic = decode_gif(&gif).unwrap();
        let f = pic.at(0.0);
        assert_eq!((f.width, f.height), (ANIM_MAX_SIDE, 200));
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn ids_cannot_escape_the_folder() {
        assert!(valid_id("bg-0123456789abcdef.jpg"));
        assert!(valid_id("bg-0123456789abcdef.gif"));
        assert!(!valid_id("bg-0123456789abcdef.png"));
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
        let (id, anim) = import_to(&tmp, &png).unwrap();
        assert!(valid_id(&id) && anim.is_none());
        assert_eq!(list_in(&tmp), vec![id.clone()]);
        let f = decode(&tmp.join(&id)).unwrap();
        assert_eq!((f.width, f.height), (64, 32));
        // Stored as BGRA: green stays dominant.
        assert!(f.data[1] > 150 && f.data[0] < 80 && f.data[2] < 80);
        assert!(image::open(tmp.join("not-there.jpg")).is_err());
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Importing a still picture must not cache it as missing: it has to show at once.
    #[test]
    fn imported_still_is_not_cached_as_missing() {
        let id = "bg-0000000000test01.jpg";
        CACHE.lock().insert(id.to_string(), Entry::Ready(None));
        remember_import(id, None);
        assert!(CACHE.lock().get(id).is_none());
        let still = Picture::still(Frame::new(16, 16, vec![0u8; 16 * 16 * 4]));
        remember_import(id, Some(still));
        assert!(matches!(CACHE.lock().get(id), Some(Entry::Ready(Some(_)))));
        CACHE.lock().remove(id);
    }
}
