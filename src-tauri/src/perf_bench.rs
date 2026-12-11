//! Per-frame cost of each pipeline stage at real sizes.
//! `cargo test --release --lib perf_bench -- --ignored --nocapture`
use crate::compositor::layout::*;
use crate::compositor::*;
use crate::frame::Frame;
use std::time::Instant;

fn time<T>(name: &str, n: u32, mut f: impl FnMut() -> T) {
    let _ = f();
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(f());
    }
    println!("BENCH {name:<48} {:>7.2} ms", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
}

#[test]
#[ignore]
fn perf_bench() {
    let (cw, ch) = (1920u32, 1080u32);
    let screen_full = Frame::new(3024, 1964, vec![128u8; 3024 * 1964 * 4]);
    let screen_fit = Frame::new(1662, 1080, vec![128u8; 1662 * 1080 * 4]);
    let cam1080 = Frame::new(1920, 1080, vec![90u8; 1920 * 1080 * 4]);
    let cam720 = Frame::new(1280, 720, vec![90u8; 1280 * 720 * 4]);
    let layout = Layout { kind: LayoutKind::Pip, ..Default::default() };
    let scene = compute_scene(&layout, cw, ch, true, true);
    let mut canvas = vec![0u8; (cw * ch * 4) as usize];
    let mut r = Renderer::new(true);
    for (name, s, c) in [("render screen 3024x1964 + cam 1080p", &screen_full, &cam1080), ("render screen 1662x1080 + cam 1080p", &screen_fit, &cam1080), ("render screen 1662x1080 + cam 720p", &screen_fit, &cam720)] {
        time(name, 30, || {
            r.render(&mut canvas, cw, ch, Background::Color([0, 0, 0, 255]), &scene,
                Some(ScreenInput { frame: s, crop: (0.0, 0.0, s.width as f64, s.height as f64), fit: ScreenFit::Contain }),
                Some(CameraInput { frame: c, mirror: true, border_color: [255; 4], alpha: false }));
        });
    }
    let screen_cap = Frame::new(1920, 1247, vec![128u8; 1920 * 1247 * 4]);
    time("render screen 1920x1247 (new capture) + cam 1080p", 30, || {
        r.render(&mut canvas, cw, ch, Background::Color([0, 0, 0, 255]), &scene,
            Some(ScreenInput { frame: &screen_cap, crop: (0.0, 0.0, 1920.0, 1247.0), fit: ScreenFit::Contain }),
            Some(CameraInput { frame: &cam1080, mirror: true, border_color: [255; 4], alpha: false }));
    });
    let cam_scene = compute_scene(&Layout { kind: LayoutKind::CameraOnly, ..Default::default() }, cw, ch, false, true);
    time("render camera-only 1080p mirrored", 30, || {
        r.render(&mut canvas, cw, ch, Background::Color([0, 0, 0, 255]), &cam_scene, None, Some(CameraInput { frame: &cam1080, mirror: true, border_color: [255; 4], alpha: false }));
    });
    // Screen capture copy (padded stride).
    let stride = 3024 * 4 + 64;
    let raw = vec![7u8; stride * 1964];
    time("pack_rows 3024x1964", 30, || crate::frame::pack_rows(&raw, 3024, 1964, stride));
    // Camera decode YUYV 1080p through nokhwa + swap.
    let yuyv = vec![128u8; 1920 * 1080 * 2];
    time("camera nokhwa YUYV->RGBA + BGRA swap 1080p", 20, || {
        let buf = nokhwa::Buffer::new(nokhwa::utils::Resolution::new(1920, 1080), &yuyv, nokhwa::utils::FrameFormat::YUYV);
        let img = buf.decode_image::<nokhwa::pixel_format::RgbAFormat>().unwrap();
        let mut d = img.into_raw();
        for px in d.chunks_exact_mut(4) { px.swap(0, 2); px[3] = 255; }
        d
    });
    let mut out = Vec::new();
    time("camera fast YUYV->BGRA 1080p", 30, || crate::camera::yuyv_to_bgra(&yuyv, &mut out));
    // Preview: downscale + JPEG.
    time("preview downscale 1080p->720p + jpeg", 30, || {
        let small = r.downscale(&canvas, cw, ch, 1280, 720).unwrap();
        crate::recorder::encode_jpeg(&small, 1280, 720, 78)
    });
    // Track writer screen fit.
    let mut rs = fast_image_resize::Resizer::new();
    time("track resize screen 3024x1964 -> 1920x1247", 20, || {
        let src = fast_image_resize::images::ImageRef::new(3024, 1964, &screen_full.data, fast_image_resize::PixelType::U8x4).unwrap();
        let mut dst = fast_image_resize::images::Image::new(1920, 1247, fast_image_resize::PixelType::U8x4);
        rs.resize(&src, &mut dst, &fast_image_resize::ResizeOptions::new().resize_alg(fast_image_resize::ResizeAlg::Convolution(fast_image_resize::FilterType::Bilinear)).use_alpha(false)).unwrap();
        dst
    });
    time("track resize camera 1080p -> 720p", 20, || {
        let src = fast_image_resize::images::ImageRef::new(1920, 1080, &cam1080.data, fast_image_resize::PixelType::U8x4).unwrap();
        let mut dst = fast_image_resize::images::Image::new(1280, 720, fast_image_resize::PixelType::U8x4);
        rs.resize(&src, &mut dst, &fast_image_resize::ResizeOptions::new().resize_alg(fast_image_resize::ResizeAlg::Convolution(fast_image_resize::FilterType::Bilinear)).use_alpha(false)).unwrap();
        dst
    });
    // Camera background blur composite at 1080p (mask given).
    let mut fx = crate::camera_fx::FxProcessor::new();
    let mask = vec![200u8; 1920 * 1080];
    time("camera fx blur composite 1080p", 20, || fx.composite(&cam1080, &mask, CameraBackground::Blur, None, true));
    time("camera fx vision mask 1080p", 10, || fx.person_mask(&cam1080));
    let cam540 = Frame::new(960, 540, vec![90u8; 960 * 540 * 4]);
    time("camera fx vision mask 540p", 10, || fx.person_mask(&cam540));
    time("copy 1080p frame (Vec clone)", 30, || cam1080.data.clone());
}
