//! FFmpeg integration: binary discovery, hardware encoder detection, the live segment
//! encoder (raw BGRA frames over stdin) and post-segment muxing.

use crate::error::{AppError, AppResult};
use crossbeam_channel::{bounded, Receiver, Sender};
use serde::Serialize;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum H264Encoder {
    VideoToolbox,
    Nvenc,
    Qsv,
    Amf,
    X264,
}

impl H264Encoder {
    pub fn codec(self) -> &'static str {
        match self {
            H264Encoder::VideoToolbox => "h264_videotoolbox",
            H264Encoder::Nvenc => "h264_nvenc",
            H264Encoder::Qsv => "h264_qsv",
            H264Encoder::Amf => "h264_amf",
            H264Encoder::X264 => "libx264",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegInfo {
    pub ffmpeg: PathBuf,
    pub ffprobe: Option<PathBuf>,
    pub version: String,
    /// Best available hardware encoder, if any works on this machine.
    pub hardware: Option<H264Encoder>,
    pub has_x264: bool,
}

impl FfmpegInfo {
    /// Encoder for live recording: hardware when available (low CPU), else x264 veryfast.
    pub fn live_encoder(&self) -> H264Encoder {
        self.hardware.unwrap_or(H264Encoder::X264)
    }
}

fn candidates(name: &str) -> Vec<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut v = Vec::new();
    // Bundled sidecar next to the executable.
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            v.push(dir.join(&exe));
            v.push(dir.join("../Resources").join(&exe));
        }
    }
    if let Ok(p) = which::which(&exe) {
        v.push(p);
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/snap/bin"] {
        v.push(Path::new(d).join(&exe));
    }
    v
}

pub fn locate(name: &str, env: &str) -> Option<PathBuf> {
    if let Ok(p) = std::env::var(env) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    // First candidate that actually runs: a bundled binary that cannot load (wrong
    // architecture, broken signature) must not shadow a working one on PATH.
    candidates(name).into_iter().filter(|p| p.is_file()).find(|p| {
        let ok = command(p).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
        if !ok {
            log::warn!("skipping unusable {name} at {}", p.display());
        }
        ok
    })
}

fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

pub fn command(bin: &Path) -> Command {
    let mut c = Command::new(bin);
    quiet(&mut c);
    c
}

fn encoder_works(ffmpeg: &Path, codec: &str) -> bool {
    command(ffmpeg)
        .args(["-hide_banner", "-v", "error", "-f", "lavfi", "-i", "color=c=black:s=256x256:r=30:d=0.2", "-c:v", codec, "-pix_fmt", "yuv420p", "-f", "null", "-"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn detect() -> AppResult<FfmpegInfo> {
    let ffmpeg = locate("ffmpeg", "MERO_FFMPEG").ok_or(AppError::FfmpegMissing)?;
    let ffprobe = locate("ffprobe", "MERO_FFPROBE");
    let out = command(&ffmpeg).arg("-version").output()?;
    let version = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("ffmpeg").to_string();
    let encoders = command(&ffmpeg).args(["-hide_banner", "-encoders"]).output()?;
    let list = String::from_utf8_lossy(&encoders.stdout).to_string();
    let order: &[H264Encoder] = if cfg!(target_os = "macos") {
        &[H264Encoder::VideoToolbox]
    } else {
        &[H264Encoder::Nvenc, H264Encoder::Qsv, H264Encoder::Amf]
    };
    let hardware = order.iter().copied().find(|e| list.contains(e.codec()) && encoder_works(&ffmpeg, e.codec()));
    let has_x264 = list.contains("libx264");
    Ok(FfmpegInfo { ffmpeg, ffprobe, version, hardware, has_x264 })
}

/// Arguments for an H.264 encoder. `bpp` = bits per pixel per frame (bitrate control for
/// hardware encoders), `crf` for x264.
pub fn h264_args(enc: H264Encoder, width: u32, height: u32, fps: u32, bpp: f64, crf: u32, preset: &str) -> Vec<String> {
    let bitrate = ((width as f64 * height as f64 * fps as f64 * bpp) / 1000.0).round().max(500.0) as u64;
    let gop = (fps * 2).to_string();
    let mut a: Vec<String> = vec!["-c:v".into(), enc.codec().into()];
    match enc {
        H264Encoder::X264 => {
            a.extend(["-preset", preset, "-crf", &crf.to_string(), "-profile:v", "high"].map(String::from));
        }
        H264Encoder::VideoToolbox => {
            a.extend(["-b:v".to_string(), format!("{bitrate}k"), "-maxrate".into(), format!("{}k", bitrate * 3 / 2), "-bufsize".into(), format!("{}k", bitrate * 2)]);
            a.extend(["-profile:v", "high", "-allow_sw", "1"].map(String::from));
        }
        _ => {
            a.extend(["-b:v".to_string(), format!("{bitrate}k"), "-maxrate".into(), format!("{}k", bitrate * 3 / 2), "-bufsize".into(), format!("{}k", bitrate * 2)]);
        }
    }
    a.extend(["-g".to_string(), gop, "-pix_fmt".into(), "yuv420p".into()]);
    a
}

/// Frame buffers flowing from the compositor to the encoder thread.
pub type FrameBuf = Arc<Vec<u8>>;

/// Live encoder for one segment. Frames are sent over a bounded channel to a writer thread
/// that feeds ffmpeg's stdin; the output is fragmented MP4 so a crash leaves a playable file.
pub struct SegmentEncoder {
    tx: Option<Sender<FrameBuf>>,
    handle: Option<JoinHandle<AppResult<u64>>>,
}

impl SegmentEncoder {
    pub fn start(info: &FfmpegInfo, enc: H264Encoder, width: u32, height: u32, fps: u32, out: &Path) -> AppResult<Self> {
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-v".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "bgra".into(),
            "-s".into(),
            format!("{width}x{height}"),
            "-r".into(),
            fps.to_string(),
            "-i".into(),
            "pipe:0".into(),
        ];
        // High bitrate intermediate: checkpoints are re-encoded on export.
        args.extend(h264_args(enc, width, height, fps, 0.16, 18, "veryfast"));
        args.extend(["-movflags", "+frag_keyframe+empty_moov+default_base_moof", "-f", "mp4"].map(String::from));
        args.push(out.to_string_lossy().into_owned());

        let mut child = command(&info.ffmpeg).args(&args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| AppError::msg("ffmpeg stdin unavailable"))?;
        let (tx, rx) = bounded::<FrameBuf>(6);
        let expected = (width * height * 4) as usize;
        let handle = std::thread::Builder::new()
            .name("segment-encoder".into())
            .spawn(move || writer_loop(child, stdin, rx, expected))?;
        Ok(Self { tx: Some(tx), handle: Some(handle) })
    }

    /// Queue a frame. Blocks briefly when the encoder is behind (backpressure).
    pub fn send(&self, frame: FrameBuf) -> bool {
        match &self.tx {
            Some(tx) => tx.send(frame).is_ok(),
            None => false,
        }
    }

    /// Close the input and wait for ffmpeg to finish writing. Returns frames written.
    pub fn finish(mut self) -> AppResult<u64> {
        drop(self.tx.take());
        match self.handle.take() {
            Some(h) => h.join().map_err(|_| AppError::msg("encoder thread panicked"))?,
            None => Ok(0),
        }
    }
}

impl Drop for SegmentEncoder {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn writer_loop(mut child: Child, stdin: ChildStdin, rx: Receiver<FrameBuf>, expected: usize) -> AppResult<u64> {
    crate::platform::set_thread_role(crate::platform::ThreadRole::Realtime);
    let mut w = BufWriter::with_capacity(1 << 20, stdin);
    let mut frames = 0u64;
    let mut write_err = None;
    for f in rx.iter() {
        if f.len() != expected {
            continue;
        }
        if let Err(e) = w.write_all(&f) {
            write_err = Some(e);
            break;
        }
        frames += 1;
    }
    // Drain so the producer never blocks after a failure.
    let _ = w.flush();
    drop(w);
    let mut err = String::new();
    if let Some(mut s) = child.stderr.take() {
        let _ = s.read_to_string(&mut err);
    }
    let status = child.wait()?;
    if !status.success() || write_err.is_some() {
        return Err(AppError::msg(format!("video encoder failed: {} {}", write_err.map(|e| e.to_string()).unwrap_or_default(), err.trim())));
    }
    Ok(frames)
}

/// Mux the raw video with zero or more WAV tracks into the final segment file. Audio is
/// mixed, resampled to 48 kHz stereo, shifted by `audio_delay_ms` (positive = later, to
/// match a camera that lags the microphone), padded with silence and cut to the exact video
/// duration so every segment has an audio track and A/V stay aligned across checkpoints.
pub fn mux_segment(info: &FfmpegInfo, video: &Path, audio: &[PathBuf], duration: f64, audio_delay_ms: i32, out: &Path) -> AppResult<()> {
    let dur = format!("{duration:.6}");
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-v".into(), "error".into(), "-y".into(), "-i".into(), video.to_string_lossy().into()];
    let audio: Vec<&PathBuf> = audio.iter().filter(|p| wav_has_samples(p)).collect();
    let fmt = format!("aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo{}", delay_filter(audio_delay_ms));
    if audio.is_empty() {
        args.extend(["-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo"].map(String::from));
        args.extend(["-map", "0:v:0", "-map", "1:a:0"].map(String::from));
    } else {
        for a in &audio {
            args.push("-i".into());
            args.push(a.to_string_lossy().into());
        }
        let mut fc = String::new();
        for i in 0..audio.len() {
            fc.push_str(&format!("[{}:a]{fmt}[a{i}];", i + 1));
        }
        if audio.len() == 1 {
            fc.push_str("[a0]apad[aout]");
        } else {
            for i in 0..audio.len() {
                fc.push_str(&format!("[a{i}]"));
            }
            fc.push_str(&format!("amix=inputs={}:duration=longest:normalize=0,apad[aout]", audio.len()));
        }
        args.extend(["-filter_complex".into(), fc, "-map".into(), "0:v:0".into(), "-map".into(), "[aout]".into()]);
    }
    args.extend(["-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-t"].map(String::from));
    args.push(dur);
    args.extend(["-movflags", "+faststart"].map(String::from));
    args.push(out.to_string_lossy().into());
    run(&info.ffmpeg, &args)
}

/// Filter suffix shifting audio by `ms` (positive delays, negative advances).
pub fn delay_filter(ms: i32) -> String {
    match ms {
        0 => String::new(),
        d if d > 0 => format!(",adelay=delays={d}:all=1"),
        d => format!(",atrim=start={:.3},asetpts=PTS-STARTPTS", -d as f64 / 1000.0),
    }
}

fn wav_has_samples(p: &Path) -> bool {
    hound::WavReader::open(p).map(|r| r.duration() > 0).unwrap_or(false)
}

pub fn run(bin: &Path, args: &[String]) -> AppResult<()> {
    let out = command(bin).args(args).stdin(Stdio::null()).output()?;
    if !out.status.success() {
        return Err(AppError::msg(format!("ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(())
}

/// Duration in seconds of a media file (ffprobe, falling back to ffmpeg's banner).
pub fn probe_duration(info: &FfmpegInfo, path: &Path) -> AppResult<f64> {
    if let Some(probe) = &info.ffprobe {
        let out = command(probe)
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
            .arg(path)
            .output()?;
        if let Ok(d) = String::from_utf8_lossy(&out.stdout).trim().parse::<f64>() {
            return Ok(d);
        }
    }
    let out = command(&info.ffmpeg).arg("-i").arg(path).output()?;
    let err = String::from_utf8_lossy(&out.stderr);
    let d = err
        .split("Duration: ")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .and_then(|t| {
            let p: Vec<f64> = t.trim().split(':').filter_map(|x| x.parse().ok()).collect();
            (p.len() == 3).then(|| p[0] * 3600.0 + p[1] * 60.0 + p[2])
        })
        .ok_or_else(|| AppError::msg("could not determine duration"))?;
    Ok(d)
}

/// Extract a thumbnail JPEG from a video file.
pub fn thumbnail(info: &FfmpegInfo, video: &Path, at: f64, out: &Path) -> AppResult<()> {
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-ss".into(),
        format!("{at:.3}"),
        "-i".into(),
        video.to_string_lossy().into(),
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        "scale=480:-2".into(),
        out.to_string_lossy().into(),
    ];
    run(&info.ffmpeg, &args)
}
