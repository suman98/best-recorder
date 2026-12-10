//! Shared video frame types. All frames are tightly packed BGRA8 (stride == width * 4).

use parking_lot::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Maps a frame's pixels back to global desktop coordinates (points), used to place the
/// mouse cursor inside the captured image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenGeometry {
    /// Global position (points) of the frame's top-left pixel.
    pub origin_x: f64,
    pub origin_y: f64,
    /// Size of the captured area in points.
    pub points_w: f64,
    pub points_h: f64,
}

impl ScreenGeometry {
    /// Convert a global cursor position (points) to pixel coordinates of a frame of the
    /// given size. Returns `None` when the cursor is outside the captured area.
    pub fn to_pixels(&self, gx: f64, gy: f64, frame_w: u32, frame_h: u32) -> Option<(f64, f64)> {
        if self.points_w <= 0.0 || self.points_h <= 0.0 {
            return None;
        }
        let nx = (gx - self.origin_x) / self.points_w;
        let ny = (gy - self.origin_y) / self.points_h;
        if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
            return None;
        }
        Some((nx * frame_w as f64, ny * frame_h as f64))
    }
}

#[derive(Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// BGRA8, tightly packed.
    pub data: Vec<u8>,
    pub captured_at: Instant,
    pub geometry: Option<ScreenGeometry>,
}

impl Frame {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        debug_assert_eq!(data.len(), (width * height * 4) as usize);
        Self { width, height, data, captured_at: Instant::now(), geometry: None }
    }
}

/// Latest-frame mailbox shared between a capture thread (producer) and the compositor
/// (consumer). Producers never block on consumers: old frames are simply replaced.
#[derive(Default)]
pub struct FrameSlot {
    latest: Mutex<Option<Arc<Frame>>>,
    seq: AtomicU64,
}

impl FrameSlot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn publish(&self, frame: Frame) {
        self.publish_arc(Arc::new(frame));
    }

    pub fn publish_arc(&self, frame: Arc<Frame>) {
        *self.latest.lock() = Some(frame);
        self.seq.fetch_add(1, Ordering::Release);
    }

    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.latest.lock().clone()
    }

    pub fn seq(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn clear(&self) {
        *self.latest.lock() = None;
    }

}

/// Copy rows out of a strided buffer into a tightly packed BGRA vector.
pub fn pack_rows(src: &[u8], width: usize, height: usize, stride: usize) -> Vec<u8> {
    let row = width * 4;
    if stride == row && src.len() >= row * height {
        return src[..row * height].to_vec();
    }
    let mut out = Vec::with_capacity(row * height);
    for y in 0..height {
        let start = y * stride;
        out.extend_from_slice(&src[start..start + row]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_maps_cursor_into_pixels() {
        let g = ScreenGeometry { origin_x: 100.0, origin_y: 50.0, points_w: 1000.0, points_h: 500.0 };
        assert_eq!(g.to_pixels(600.0, 300.0, 2000, 1000), Some((1000.0, 500.0)));
        assert_eq!(g.to_pixels(50.0, 300.0, 2000, 1000), None);
    }

    #[test]
    fn pack_rows_strips_padding() {
        let src: Vec<u8> = (0..24).collect(); // 2 rows, stride 12, width 2 (8 bytes)
        let out = pack_rows(&src, 2, 2, 12);
        assert_eq!(out, vec![0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15, 16, 17, 18, 19]);
    }
}
