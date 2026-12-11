//! Final video generation: trims and concatenates the retained checkpoints in timeline order,
//! scales them to the chosen preset and encodes H.264/AAC MP4 with progress + cancellation.

use crate::encoder::{self, FfmpegInfo, H264Encoder};
use crate::error::{AppError, AppResult};
use crate::segments::SessionManifest;
use crate::storage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    Standard,
    High,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EncoderChoice {
    Auto,
    Hardware,
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FitMode {
    /// Letterbox / pillarbox with black bars.
    Fit,
    /// Scale to cover and crop the overflow.
    Fill,
    /// Letterbox over a blurred, zoomed copy of the video.
    Blur,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub quality: Quality,
    pub encoder: EncoderChoice,
    pub fit: FitMode,
    /// Absolute output path; defaults to the exports folder.
    pub output_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportProgress {
    pub job_id: String,
    pub session_id: String,
    /// 0..1
    pub progress: f64,
    pub speed: Option<f64>,
    pub eta_secs: Option<f64>,
    pub state: String,
    pub output_path: String,
    pub error: Option<String>,
}

pub struct ExportInput {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
}

pub fn inputs_for(session: &SessionManifest) -> AppResult<Vec<ExportInput>> {
    let dir = storage::session_dir(&session.id);
    let v: Vec<ExportInput> = session
        .retained()
        .into_iter()
        .map(|s| ExportInput { path: dir.join(&s.file), start: s.trim_start, end: s.trim_end })
        .filter(|i| i.path.exists())
        .collect();
    if v.is_empty() {
        return Err(AppError::msg("nothing to export: every checkpoint was deleted or failed"));
    }
    Ok(v)
}

fn pick_encoder(info: &FfmpegInfo, opts: &ExportOptions) -> H264Encoder {
    let sw = if info.has_x264 { H264Encoder::X264 } else { info.hardware.unwrap_or(H264Encoder::X264) };
    match opts.encoder {
        EncoderChoice::Software => sw,
        EncoderChoice::Hardware => info.hardware.unwrap_or(sw),
        // Max quality prefers x264 (better quality per bit); otherwise hardware for speed.
        EncoderChoice::Auto => {
            if opts.quality == Quality::Max && info.has_x264 {
                H264Encoder::X264
            } else {
                info.hardware.unwrap_or(sw)
            }
        }
    }
}

/// Build the ffmpeg argument list. Pure function so it can be unit tested.
pub fn build_args(inputs: &[ExportInput], opts: &ExportOptions, enc: H264Encoder, out: &Path) -> Vec<String> {
    let (w, h) = (opts.width & !1, opts.height & !1);
    let fps = opts.fps.clamp(10, 60);
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-v".into(), "error".into(), "-y".into()];
    for i in inputs {
        args.push("-i".into());
        args.push(i.path.to_string_lossy().into());
    }
    let mut fc = String::new();
    for (k, i) in inputs.iter().enumerate() {
        let trim = format!("trim=start={:.4}:end={:.4},setpts=PTS-STARTPTS,fps={fps}", i.start, i.end);
        match opts.fit {
            FitMode::Fit => fc.push_str(&format!(
                "[{k}:v]{trim},scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,format=yuv420p[v{k}];"
            )),
            FitMode::Fill => fc.push_str(&format!(
                "[{k}:v]{trim},scale={w}:{h}:force_original_aspect_ratio=increase:flags=lanczos,crop={w}:{h},setsar=1,format=yuv420p[v{k}];"
            )),
            FitMode::Blur => fc.push_str(&format!(
                "[{k}:v]{trim},split=2[bg{k}][fg{k}];[bg{k}]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},boxblur=luma_radius=min(h\\,w)/20:luma_power=2,eq=brightness=-0.06[bb{k}];[fg{k}]scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos[ff{k}];[bb{k}][ff{k}]overlay=(W-w)/2:(H-h)/2,setsar=1,format=yuv420p[v{k}];"
            )),
        }
        fc.push_str(&format!(
            "[{k}:a]atrim=start={:.4}:end={:.4},asetpts=PTS-STARTPTS,aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[a{k}];",
            i.start, i.end
        ));
    }
    for k in 0..inputs.len() {
        fc.push_str(&format!("[v{k}][a{k}]"));
    }
    fc.push_str(&format!("concat=n={}:v=1:a=1[vout][aout]", inputs.len()));
    args.extend(["-filter_complex".into(), fc, "-map".into(), "[vout]".into(), "-map".into(), "[aout]".into()]);

    let (bpp, crf, preset) = match opts.quality {
        Quality::Standard => (0.07, 21, "medium"),
        Quality::High => (0.12, 18, "slow"),
        Quality::Max => (0.2, 15, "slow"),
    };
    args.extend(encoder::h264_args(enc, w, h, fps, bpp, crf, preset));
    args.extend(["-r".to_string(), fps.to_string()]);
    args.extend(["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart", "-progress", "pipe:1", "-nostats"].map(String::from));
    args.push(out.to_string_lossy().into());
    args
}

#[derive(Default)]
pub struct ExportManager {
    jobs: Mutex<HashMap<String, Arc<JobHandle>>>,
}

pub struct JobHandle {
    cancel: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl JobHandle {
    pub fn new() -> Self {
        Self { cancel: AtomicBool::new(false), child: Mutex::new(None) }
    }
}

impl Default for JobHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportManager {
    pub fn cancel(&self, job_id: &str) -> AppResult<()> {
        let job = self.jobs.lock().get(job_id).cloned().ok_or_else(|| AppError::NotFound("export job".into()))?;
        job.cancel.store(true, Ordering::Relaxed);
        if let Some(c) = job.child.lock().as_mut() {
            let _ = c.kill();
        }
        Ok(())
    }

    pub fn start(self: &Arc<Self>, app: AppHandle, info: FfmpegInfo, session: SessionManifest, opts: ExportOptions) -> AppResult<String> {
        if !self.jobs.lock().is_empty() {
            return Err(AppError::InvalidState("an export is already running".into()));
        }
        let inputs = inputs_for(&session)?;
        let total: f64 = inputs.iter().map(|i| i.end - i.start).sum();
        let out = match &opts.output_path {
            Some(p) if !p.is_empty() => PathBuf::from(p),
            _ => {
                storage::ensure_dirs()?;
                unique_path(&storage::exports_dir(), &storage::sanitize(&session.title), &format!("{}x{}", opts.width, opts.height))
            }
        };
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let enc = pick_encoder(&info, &opts);
        let args = build_args(&inputs, &opts, enc, &out);
        let job_id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        let handle = Arc::new(JobHandle { cancel: AtomicBool::new(false), child: Mutex::new(None) });
        self.jobs.lock().insert(job_id.clone(), handle.clone());
        let mgr = self.clone();
        let jid = job_id.clone();
        std::thread::Builder::new().name("export".into()).spawn(move || {
            // Exports keep full speed with the app in the background.
            let _awake = crate::platform::KeepAwake::begin("Exporting video");
            let base = ExportProgress {
                job_id: jid.clone(),
                session_id: session.id.clone(),
                progress: 0.0,
                speed: None,
                eta_secs: None,
                state: "exporting".into(),
                output_path: out.to_string_lossy().into(),
                error: None,
            };
            let _ = app.emit("export://progress", base.clone());
            log::info!("export {jid} with {}: {}", enc.codec(), args.join(" "));
            let res = run_export(&info, &args, total, &handle, |p, speed| {
                let eta = speed.filter(|s| *s > 0.01).map(|s| (total * (1.0 - p)) / s);
                let _ = app.emit("export://progress", ExportProgress { progress: p, speed, eta_secs: eta, ..base.clone() });
            });
            let final_state = match res {
                Ok(()) => ExportProgress { progress: 1.0, state: "completed".into(), ..base.clone() },
                Err(e) => {
                    let _ = std::fs::remove_file(&out);
                    if handle.cancel.load(Ordering::Relaxed) {
                        ExportProgress { state: "cancelled".into(), ..base.clone() }
                    } else {
                        ExportProgress { state: "error".into(), error: Some(e.to_string()), ..base.clone() }
                    }
                }
            };
            let _ = app.emit("export://progress", final_state);
            mgr.jobs.lock().remove(&jid);
        })?;
        Ok(job_id)
    }
}

fn unique_path(dir: &Path, title: &str, suffix: &str) -> PathBuf {
    let mut p = dir.join(format!("{title} {suffix}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{title} {suffix} ({n}).mp4"));
        n += 1;
    }
    p
}

/// Run ffmpeg with `-progress pipe:1`, reporting progress (0..1) and speed.
pub fn run_export(info: &FfmpegInfo, args: &[String], total: f64, job: &JobHandle, mut on_progress: impl FnMut(f64, Option<f64>)) -> AppResult<()> {
    let mut child = encoder::command(&info.ffmpeg).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    *job.child.lock() = Some(child);
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let mut speed = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some(v) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
            if let Ok(us) = v.trim().parse::<f64>() {
                let p = if total > 0.0 { (us / 1e6 / total).clamp(0.0, 0.999) } else { 0.0 };
                on_progress(p, speed);
            }
        } else if let Some(v) = line.strip_prefix("speed=") {
            speed = v.trim().trim_end_matches('x').parse::<f64>().ok();
        }
        if job.cancel.load(Ordering::Relaxed) {
            break;
        }
    }
    let status = {
        let mut g = job.child.lock();
        let c = g.as_mut().unwrap();
        if job.cancel.load(Ordering::Relaxed) {
            let _ = c.kill();
        }
        c.wait()?
    };
    let err = err_thread.join().unwrap_or_default();
    if job.cancel.load(Ordering::Relaxed) {
        return Err(AppError::msg("export cancelled"));
    }
    if !status.success() {
        return Err(AppError::msg(format!("export failed: {}", err.trim())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtergraph_concats_in_order_with_trims() {
        let inputs = vec![
            ExportInput { path: "/a.mp4".into(), start: 0.5, end: 2.0 },
            ExportInput { path: "/b.mp4".into(), start: 0.0, end: 3.0 },
        ];
        let opts = ExportOptions { width: 1080, height: 1920, fps: 30, quality: Quality::Standard, encoder: EncoderChoice::Software, fit: FitMode::Blur, output_path: None };
        let args = build_args(&inputs, &opts, H264Encoder::X264, Path::new("/o.mp4"));
        let fc = &args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1];
        assert!(fc.contains("[0:v]trim=start=0.5000:end=2.0000"));
        assert!(fc.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1"));
        assert_eq!(args.iter().filter(|a| *a == "-i").count(), 2);
        assert_eq!(args.last().unwrap(), "/o.mp4");
    }
}
