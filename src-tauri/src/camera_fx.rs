//! Webcam background effects: blur the background, cut the person out, or put them in front
//! of a picture.
//!
//! The person mask comes from Apple Vision (`VNGeneratePersonSegmentationRequest`, macOS 12+).
//! The request is stateful, so reusing one instance across frames gives temporally stable
//! masks. Effects are applied off the compositor thread (see `recorder::camera_fx_loop`) and
//! offline when a checkpoint is re-rendered with a new layout.

use crate::compositor::CameraBackground;
use crate::frame::Frame;
use fast_image_resize as fr;

/// Whether person segmentation is available on this platform.
pub fn supported() -> bool {
    cfg!(target_os = "macos")
}

pub struct FxProcessor {
    seg: Option<segment::Segmenter>,
    seg_failed: bool,
    resizer: fr::Resizer,
    mask_full: Vec<u8>,
    small: Vec<u8>,
    blurred: Vec<u8>,
    /// Replacement image scaled to the camera frame (and blurred), keyed by (image address,
    /// frame size, flip, blur in hundredths).
    replacement: Option<((usize, u32, u32, bool, u32), Vec<u8>)>,
    /// Strength of the `Blur` background, 0..1.
    blur: f32,
    /// Blur of the `Image` background picture, 0..1.
    image_blur: f32,
}

impl Default for FxProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl FxProcessor {
    pub fn new() -> Self {
        Self {
            seg: None,
            seg_failed: false,
            resizer: fr::Resizer::new(),
            mask_full: Vec::new(),
            small: Vec::new(),
            blurred: Vec::new(),
            replacement: None,
            blur: 0.5,
            image_blur: 0.0,
        }
    }

    /// How strongly the `Blur` background blurs, and how much the `Image` picture is
    /// blurred (both 0..1).
    pub fn set_blur(&mut self, blur: f32, image_blur: f32) {
        let c = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.blur = c(blur);
        self.image_blur = c(image_blur);
    }

    /// Apply `mode` to a camera frame. Returns `None` when the effect is off, the platform
    /// has no segmentation, or `Image` has no picture (callers then use the raw frame). With
    /// `Remove`, the returned frame carries the person mask in its alpha channel. `image` is
    /// the replacement picture for `Image`; `mirror` says the frame will be shown flipped, so
    /// the picture is pre-flipped to read correctly.
    pub fn apply(&mut self, frame: &Frame, mode: CameraBackground, image: Option<&Frame>, mirror: bool) -> Option<Frame> {
        if mode == CameraBackground::None || (mode == CameraBackground::Image && image.is_none()) {
            return None;
        }
        let mask = self.person_mask(frame)?;
        let out = self.composite(frame, &mask, mode, image, mirror);
        self.mask_full = mask;
        out
    }

    /// The person mask (0..255, 255 = person) at the frame's resolution, or `None` when the
    /// platform has no segmentation.
    pub fn person_mask(&mut self, frame: &Frame) -> Option<Vec<u8>> {
        if self.seg_failed {
            return None;
        }
        if self.seg.is_none() {
            match segment::Segmenter::new() {
                Some(s) => self.seg = Some(s),
                None => {
                    self.seg_failed = true;
                    log::warn!("person segmentation unavailable");
                    return None;
                }
            }
        }
        let (mask, mw, mh) = self.seg.as_mut()?.mask(frame)?;
        let (w, h) = (frame.width, frame.height);
        // Upscale the mask (bilinear: soft, feathered edges).
        let mut full = std::mem::take(&mut self.mask_full);
        full.resize((w * h) as usize, 0);
        {
            let src = fr::images::ImageRef::new(mw, mh, &mask, fr::PixelType::U8).ok()?;
            let mut dst = fr::images::Image::from_slice_u8(w, h, &mut full, fr::PixelType::U8).ok()?;
            let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear));
            self.resizer.resize(&src, &mut dst, &opts).ok()?;
        }
        Some(full)
    }

    /// Composite `base` for `mode` with a foreground mask (0..255 per pixel, `base`-sized):
    /// cut out (`Remove`, mask in alpha), blurred background, or replacement picture.
    pub fn composite(&mut self, base: &Frame, mask: &[u8], mode: CameraBackground, image: Option<&Frame>, mirror: bool) -> Option<Frame> {
        let (w, h) = (base.width, base.height);
        if mask.len() != (w * h) as usize {
            return None;
        }
        let mut out = base.data.clone();
        match mode {
            CameraBackground::Remove => {
                for (px, m) in out.chunks_exact_mut(4).zip(mask.iter()) {
                    px[3] = *m;
                }
            }
            CameraBackground::Blur => {
                let factor = 3.0 + 18.0 * self.blur;
                let mut blurred = std::mem::take(&mut self.blurred);
                let ok = blur_into(&mut self.resizer, &mut self.small, &base.data, w, h, factor, &mut blurred);
                self.blurred = blurred;
                ok?;
                for ((px, b), m) in out.chunks_exact_mut(4).zip(self.blurred.chunks_exact(4)).zip(mask.iter()) {
                    let a = *m as u32;
                    let ia = 255 - a;
                    px[0] = ((px[0] as u32 * a + b[0] as u32 * ia) / 255) as u8;
                    px[1] = ((px[1] as u32 * a + b[1] as u32 * ia) / 255) as u8;
                    px[2] = ((px[2] as u32 * a + b[2] as u32 * ia) / 255) as u8;
                }
            }
            CameraBackground::Image => {
                let img = image?;
                let blur = (self.image_blur * 100.0).round() as u32;
                let key = (img.data.as_ptr() as usize, w, h, mirror, blur);
                if self.replacement.as_ref().map(|(k, _)| *k) != Some(key) {
                    let mut bg = crate::backgrounds::cover(&mut self.resizer, img, w, h, mirror);
                    if let Some(sharp) = bg.as_mut().filter(|_| blur > 0) {
                        // 1% = barely soft, 100% = as strong as the strongest Blur background.
                        let mut soft = Vec::new();
                        if blur_into(&mut self.resizer, &mut self.small, sharp, w, h, 1.5 + 19.5 * self.image_blur, &mut soft).is_some() {
                            *sharp = soft;
                        }
                    }
                    self.replacement = bg.map(|b| (key, b));
                }
                let (_, bg) = self.replacement.as_ref()?;
                for ((px, b), m) in out.chunks_exact_mut(4).zip(bg.chunks_exact(4)).zip(mask.iter()) {
                    let a = *m as u32;
                    let ia = 255 - a;
                    px[0] = ((px[0] as u32 * a + b[0] as u32 * ia) / 255) as u8;
                    px[1] = ((px[1] as u32 * a + b[1] as u32 * ia) / 255) as u8;
                    px[2] = ((px[2] as u32 * a + b[2] as u32 * ia) / 255) as u8;
                }
            }
            CameraBackground::None => return None,
        }
        let mut f = Frame::new(w, h, out);
        f.captured_at = base.captured_at;
        Some(f)
    }

}

/// Cheap strong blur of a `w`×`h` BGRA image into `out`: downscale by `factor`, box-blur,
/// upscale. The blur radius grows with `factor` (12 is the classic background blur).
fn blur_into(resizer: &mut fr::Resizer, small: &mut Vec<u8>, src: &[u8], w: u32, h: u32, factor: f32, out: &mut Vec<u8>) -> Option<()> {
    let factor = factor.max(1.0);
    let (sw, sh) = (((w as f32 / factor) as u32).max(4), ((h as f32 / factor) as u32).max(4));
    small.resize((sw * sh * 4) as usize, 0);
    {
        let src = fr::images::ImageRef::new(w, h, src, fr::PixelType::U8x4).ok()?;
        let mut dst = fr::images::Image::from_slice_u8(sw, sh, small, fr::PixelType::U8x4).ok()?;
        let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Box)).use_alpha(false);
        resizer.resize(&src, &mut dst, &opts).ok()?;
    }
    for _ in 0..2 {
        box_blur(small, sw as usize, sh as usize, 2);
    }
    out.resize((w * h * 4) as usize, 0);
    let src = fr::images::ImageRef::new(sw, sh, small, fr::PixelType::U8x4).ok()?;
    let mut dst = fr::images::Image::from_slice_u8(w, h, out, fr::PixelType::U8x4).ok()?;
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
    resizer.resize(&src, &mut dst, &opts).ok()?;
    Some(())
}

/// Separable box blur on a BGRA image (edges clamp).
fn box_blur(img: &mut [u8], w: usize, h: usize, r: usize) {
    let mut tmp = vec![0u8; img.len()];
    let pass = |src: &[u8], dst: &mut [u8], len: usize, lines: usize, at: &dyn Fn(usize, usize) -> usize| {
        let n = (2 * r + 1) as u32;
        for line in 0..lines {
            for i in 0..len {
                let mut acc = [0u32; 4];
                for k in 0..=2 * r {
                    let j = (i + k).saturating_sub(r).min(len - 1);
                    let p = at(line, j);
                    for c in 0..4 {
                        acc[c] += src[p + c] as u32;
                    }
                }
                let p = at(line, i);
                for c in 0..4 {
                    dst[p + c] = (acc[c] / n) as u8;
                }
            }
        }
    };
    pass(img, &mut tmp, w, h, &|y, x| (y * w + x) * 4);
    pass(&tmp, img, h, w, &|x, y| (y * w + x) * 4);
}

#[cfg(target_os = "macos")]
mod segment {
    use crate::frame::Frame;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::AllocAnyThread;
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::{
        kCVPixelFormatType_32BGRA, kCVPixelFormatType_OneComponent8, kCVReturnSuccess, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
        CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::{NSArray, NSDictionary};
    use objc2_vision::{VNGeneratePersonSegmentationRequest, VNGeneratePersonSegmentationRequestQualityLevel, VNImageRequestHandler, VNRequest};
    use std::ptr::NonNull;

    pub struct Segmenter {
        request: Retained<VNGeneratePersonSegmentationRequest>,
        input: Option<(u32, u32, CFRetained<CVPixelBuffer>)>,
    }

    // The request and pixel buffer are only used from the thread that owns the Segmenter.
    unsafe impl Send for Segmenter {}

    impl Segmenter {
        pub fn new() -> Option<Self> {
            let request = unsafe { VNGeneratePersonSegmentationRequest::new() };
            unsafe {
                request.setQualityLevel(VNGeneratePersonSegmentationRequestQualityLevel::Balanced);
                request.setOutputPixelFormat(kCVPixelFormatType_OneComponent8);
            }
            Some(Self { request, input: None })
        }

        fn input_buffer(&mut self, w: u32, h: u32) -> Option<&CVPixelBuffer> {
            if !matches!(&self.input, Some((iw, ih, _)) if *iw == w && *ih == h) {
                let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
                let r = unsafe { CVPixelBufferCreate(None, w as usize, h as usize, kCVPixelFormatType_32BGRA, None, NonNull::from(&mut raw)) };
                if r != kCVReturnSuccess {
                    return None;
                }
                let pb = unsafe { CFRetained::from_raw(NonNull::new(raw)?) };
                self.input = Some((w, h, pb));
            }
            self.input.as_ref().map(|(_, _, pb)| &**pb)
        }

        /// Person probability mask (0..255) at Vision's output resolution.
        pub fn mask(&mut self, frame: &Frame) -> Option<(Vec<u8>, u32, u32)> {
            let (w, h) = (frame.width, frame.height);
            let request = self.request.clone();
            let pb = self.input_buffer(w, h)?;
            // Copy the frame into the pixel buffer (row stride may be padded).
            unsafe {
                if CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags(0)) != kCVReturnSuccess {
                    return None;
                }
                let base = CVPixelBufferGetBaseAddress(pb) as *mut u8;
                let stride = CVPixelBufferGetBytesPerRow(pb);
                let row = (w * 4) as usize;
                for y in 0..h as usize {
                    std::ptr::copy_nonoverlapping(frame.data.as_ptr().add(y * row), base.add(y * stride), row);
                }
                CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags(0));
            }
            autoreleasepool(|_| {
                let handler = unsafe { VNImageRequestHandler::initWithCVPixelBuffer_options(VNImageRequestHandler::alloc(), pb, &NSDictionary::new()) };
                let r: &VNRequest = &request;
                let requests = NSArray::from_slice(&[r]);
                if let Err(e) = handler.performRequests_error(&requests) {
                    log::debug!("segmentation failed: {e:?}");
                    return None;
                }
                let results = unsafe { request.results() }?;
                let obs = results.firstObject()?;
                let mask = unsafe { obs.pixelBuffer() };
                let (mw, mh) = (CVPixelBufferGetWidth(&mask), CVPixelBufferGetHeight(&mask));
                unsafe {
                    if CVPixelBufferLockBaseAddress(&mask, CVPixelBufferLockFlags::ReadOnly) != kCVReturnSuccess {
                        return None;
                    }
                    let base = CVPixelBufferGetBaseAddress(&mask) as *const u8;
                    let stride = CVPixelBufferGetBytesPerRow(&mask);
                    let mut out = Vec::with_capacity(mw * mh);
                    for y in 0..mh {
                        out.extend_from_slice(std::slice::from_raw_parts(base.add(y * stride), mw));
                    }
                    CVPixelBufferUnlockBaseAddress(&mask, CVPixelBufferLockFlags::ReadOnly);
                    Some((out, mw as u32, mh as u32))
                }
            })
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod segment {
    use crate::frame::Frame;

    pub struct Segmenter;

    impl Segmenter {
        pub fn new() -> Option<Self> {
            None
        }
        pub fn mask(&mut self, _frame: &Frame) -> Option<(Vec<u8>, u32, u32)> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The background picture must read the right way round in the final video whether or
    /// not the camera is mirrored.
    #[test]
    fn background_picture_is_never_mirrored_in_the_output() {
        use crate::compositor::{Background, CameraInput, Renderer};
        let (w, h) = (64u32, 36u32);
        // Picture: left half red, right half blue (BGRA).
        let pic: Vec<u8> = (0..w * h).flat_map(|i| if i % w < w / 2 { [0u8, 0, 255, 255] } else { [255, 0, 0, 255] }).collect();
        let pic = Frame::new(w, h, pic);
        let cam = Frame::new(w, h, vec![128; (w * h * 4) as usize]);
        let mask = vec![0u8; (w * h) as usize]; // all background
        for mirror in [false, true] {
            let mut fx = FxProcessor::new();
            let out = fx.composite(&cam, &mask, CameraBackground::Image, Some(&pic), mirror).unwrap();
            let layout = crate::compositor::Layout { kind: crate::compositor::layout::LayoutKind::CameraOnly, ..Default::default() };
            let scene = crate::compositor::compute_scene(&layout, w, h, false, true);
            let mut canvas = vec![0u8; (w * h * 4) as usize];
            Renderer::new(true).render(&mut canvas, w, h, Background::Color([0, 0, 0, 255]), &scene, None, Some(CameraInput { frame: &out, mirror, border_color: [0; 4], alpha: false }));
            let left = &canvas[(h / 2 * w * 4 + 8) as usize..][..4];
            assert_eq!(left[2], 255, "mirror {mirror}: the picture's left side shows on the left ({left:?})");
        }
    }

    #[test]
    fn blur_strength_follows_the_setting() {
        let (w, h) = (320u32, 180u32);
        let stripes: Vec<u8> = (0..w * h).flat_map(|i| if (i % w) / 6 % 2 == 0 { [0u8, 0, 0, 255] } else { [255, 255, 255, 255] }).collect();
        // Spread of brightness along the middle row, away from the edges.
        let spread = |px: &[u8]| {
            let v: Vec<i32> = px[(h / 2 * w * 4) as usize..((h / 2 + 1) * w * 4) as usize].chunks_exact(4).map(|p| p[1] as i32).skip(60).take(200).collect();
            v.iter().max().unwrap() - v.iter().min().unwrap()
        };
        let (mut rs, mut small) = (fr::Resizer::new(), Vec::new());
        let mut run = |factor: f32| {
            let mut out = Vec::new();
            blur_into(&mut rs, &mut small, &stripes, w, h, factor, &mut out).unwrap();
            spread(&out)
        };
        let (light, strong) = (run(1.5), run(21.0));
        assert!(light > strong, "more blur flattens more: {light} vs {strong}");
        assert!(strong < 20, "{strong}");
        let mut fx = FxProcessor::new();
        fx.set_blur(7.0, f32::NAN);
        assert_eq!((fx.blur, fx.image_blur), (1.0, 0.0));
    }

    #[test]
    fn box_blur_flattens_impulse() {
        let (w, h) = (9usize, 9usize);
        let mut img = vec![0u8; w * h * 4];
        let c = (4 * w + 4) * 4;
        img[c] = 255;
        box_blur(&mut img, w, h, 1);
        assert!(img[c] < 255 && img[c] > 0);
        assert!(img[(4 * w + 5) * 4] > 0);
    }

    /// Real Vision run on a synthetic frame: must return a mask without crashing.
    #[cfg(target_os = "macos")]
    #[test]
    fn vision_segmentation_runs() {
        let frame = Frame::new(320, 180, vec![120u8; 320 * 180 * 4]);
        let mut fx = FxProcessor::new();
        let out = fx.apply(&frame, CameraBackground::Remove, None, false).expect("vision segmentation");
        assert_eq!(out.data.len(), frame.data.len());
        let blurred = fx.apply(&frame, CameraBackground::Blur, None, false).expect("blur");
        assert_eq!(blurred.width, 320);
        // No person in a flat grey frame: the replacement picture should dominate.
        let pic = Frame::new(64, 36, [10u8, 20, 230, 255].repeat(64 * 36));
        let replaced = fx.apply(&frame, CameraBackground::Image, Some(&pic), true).expect("replace");
        let c = ((90 * 320 + 160) * 4) as usize;
        assert!(replaced.data[c + 2] > 150, "background not replaced: {:?}", &replaced.data[c..c + 4]);
        assert!(fx.apply(&frame, CameraBackground::Image, None, false).is_none());
    }
}
