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
    /// Replacement image scaled to the camera frame, keyed by (image address, frame size, flip).
    replacement: Option<((usize, u32, u32, bool), Vec<u8>)>,
}

impl Default for FxProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl FxProcessor {
    pub fn new() -> Self {
        Self { seg: None, seg_failed: false, resizer: fr::Resizer::new(), mask_full: Vec::new(), small: Vec::new(), blurred: Vec::new(), replacement: None }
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
                self.blur(base)?;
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
                let key = (img.data.as_ptr() as usize, w, h, mirror);
                if self.replacement.as_ref().map(|(k, _)| *k) != Some(key) {
                    self.replacement = crate::backgrounds::cover(&mut self.resizer, img, w, h, mirror).map(|b| (key, b));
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

    /// Strong, cheap background blur: downscale ~12x, box-blur, upscale.
    fn blur(&mut self, frame: &Frame) -> Option<()> {
        let (w, h) = (frame.width, frame.height);
        let (sw, sh) = ((w / 12).max(4), (h / 12).max(4));
        self.small.resize((sw * sh * 4) as usize, 0);
        {
            let src = fr::images::ImageRef::new(w, h, &frame.data, fr::PixelType::U8x4).ok()?;
            let mut dst = fr::images::Image::from_slice_u8(sw, sh, &mut self.small, fr::PixelType::U8x4).ok()?;
            let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Box)).use_alpha(false);
            self.resizer.resize(&src, &mut dst, &opts).ok()?;
        }
        for _ in 0..2 {
            box_blur(&mut self.small, sw as usize, sh as usize, 2);
        }
        self.blurred.resize((w * h * 4) as usize, 0);
        let src = fr::images::ImageRef::new(sw, sh, &self.small, fr::PixelType::U8x4).ok()?;
        let mut dst = fr::images::Image::from_slice_u8(w, h, &mut self.blurred, fr::PixelType::U8x4).ok()?;
        let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear)).use_alpha(false);
        self.resizer.resize(&src, &mut dst, &opts).ok()?;
        Some(())
    }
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
