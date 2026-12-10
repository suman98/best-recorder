//! Microphone capture (cpal, all platforms), noise suppression, level metering, and the WAV
//! sink used by both the microphone and system-audio captures while a segment is recording.

use crate::error::{AppError, AppResult};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hound::{SampleFormat, WavSpec, WavWriter};
use parking_lot::Mutex;
use serde::Serialize;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Records interleaved f32 samples to a WAV file while armed. The audio callback only takes
/// a short uncontended lock; when not armed samples are dropped.
#[derive(Default)]
pub struct WavSink {
    writer: Mutex<Option<WavWriter<BufWriter<File>>>>,
    frames: AtomicU64,
}

impl WavSink {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn start(&self, path: &Path, sample_rate: u32, channels: u16) -> AppResult<()> {
        let spec = WavSpec { channels, sample_rate, bits_per_sample: 32, sample_format: SampleFormat::Float };
        let w = WavWriter::create(path, spec).map_err(|e| AppError::msg(format!("wav: {e}")))?;
        self.frames.store(0, Ordering::Relaxed);
        *self.writer.lock() = Some(w);
        Ok(())
    }

    pub fn is_armed(&self) -> bool {
        self.writer.lock().is_some()
    }

    pub fn write(&self, samples: impl Iterator<Item = f32>, channels: usize) {
        let mut g = self.writer.lock();
        if let Some(w) = g.as_mut() {
            let mut n = 0u64;
            for s in samples {
                if w.write_sample(s).is_err() {
                    break;
                }
                n += 1;
            }
            self.frames.fetch_add(n / channels.max(1) as u64, Ordering::Relaxed);
        }
    }

    /// Finalize the file. Returns the number of audio frames written.
    pub fn stop(&self) -> u64 {
        if let Some(w) = self.writer.lock().take() {
            let _ = w.finalize();
        }
        self.frames.load(Ordering::Relaxed)
    }
}

pub fn list_inputs() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string());
    let mut out = Vec::new();
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            let Ok(desc) = d.description() else { continue };
            let name = desc.name().to_string();
            out.push(AudioDeviceInfo { id: name.clone(), is_default: Some(&name) == default_name.as_ref(), name });
        }
    }
    out
}

fn find_input(id: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(id) = id {
        if let Ok(devs) = host.input_devices() {
            for d in devs {
                if d.description().map(|x| x.name() == id).unwrap_or(false) {
                    return Some(d);
                }
            }
        }
    }
    host.default_input_device()
}

/// RNNoise noise suppression (nnnoiseless) for one interleaved stream: removes steady
/// background noise such as fans, hum and hiss while keeping speech. Between words, when
/// RNNoise hears no voice, a gate lowers what is left further. Works on 10 ms frames, so its
/// output trails the input by up to one frame.
pub struct Denoiser {
    channels: usize,
    /// Current gate gain (GATE_FLOOR..1) and frames left before it starts closing.
    gate: f32,
    hold: u32,
    /// Background level (frame RMS of the input), tracked from its minimum. RNNoise can take
    /// steady noise for voice until it has heard someone speak; a frame only counts as voice
    /// when it is also clearly louder than the background.
    floor: f32,
    states: Vec<Box<nnnoiseless::DenoiseState<'static>>>,
    /// Input not yet processed, per channel.
    pending: Vec<Vec<f32>>,
    frame_in: Vec<f32>,
    frame_out: Vec<f32>,
    out: Vec<f32>,
}

impl Denoiser {
    const FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
    /// Voice probability that opens the gate.
    const VOICE: f32 = 0.5;
    /// Frames (10 ms) the gate stays open after the last voiced frame, so word endings and
    /// short pauses are kept.
    const HOLD: u32 = 30;
    /// Gate gain with no voice (about -16 dB): quieter, never fully silent.
    const GATE_FLOOR: f32 = 0.16;
    /// Fraction of the way to the floor the gate closes per frame (~100 ms).
    const RELEASE: f32 = 0.1;
    /// Voice must be this much louder than the background (about 5 dB).
    const ABOVE_FLOOR: f32 = 1.8;
    /// How fast the background estimate may rise per frame (about 0.5 dB a second).
    const FLOOR_RISE: f32 = 1.0006;

    pub fn new(channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            channels,
            gate: 1.0,
            hold: Self::HOLD,
            floor: 0.0,
            states: (0..channels).map(|_| nnnoiseless::DenoiseState::new()).collect(),
            pending: (0..channels).map(|_| Vec::with_capacity(Self::FRAME * 8)).collect(),
            frame_in: vec![0.0; Self::FRAME],
            frame_out: vec![0.0; Self::FRAME],
            out: Vec::with_capacity(Self::FRAME * 8 * channels),
        }
    }

    /// RNNoise is trained on 48 kHz audio; 44.1 kHz is close enough to work well.
    pub fn supports_rate(rate: u32) -> bool {
        (44_100..=48_000).contains(&rate)
    }

    /// Feed interleaved samples (-1..1); returns the denoised samples ready so far.
    pub fn process(&mut self, data: &[f32]) -> &[f32] {
        let ch = self.channels;
        self.out.clear();
        for frame in data.chunks_exact(ch) {
            for (c, s) in frame.iter().enumerate() {
                self.pending[c].push(*s);
            }
        }
        while self.pending[0].len() >= Self::FRAME {
            let start = self.out.len();
            self.out.resize(start + Self::FRAME * ch, 0.0);
            let mut voice = 0f32;
            let mut level = 0f32;
            for c in 0..ch {
                let frame = &self.pending[c][..Self::FRAME];
                level = level.max((frame.iter().map(|s| s * s).sum::<f32>() / Self::FRAME as f32).sqrt());
                // nnnoiseless works in 16-bit sample units.
                for (d, s) in self.frame_in.iter_mut().zip(&self.pending[c][..Self::FRAME]) {
                    *d = s * 32768.0;
                }
                voice = voice.max(self.states[c].process_frame(&mut self.frame_out, &self.frame_in));
                for (i, s) in self.frame_out.iter().enumerate() {
                    self.out[start + i * ch + c] = s / 32768.0;
                }
                self.pending[c].drain(..Self::FRAME);
            }
            // Gate: open at once on voice, close slowly after the hold. The gain ramps across
            // the frame so it never clicks.
            self.floor = if self.floor <= 0.0 || level < self.floor { level.max(1e-6) } else { self.floor * Self::FLOOR_RISE };
            if voice >= Self::VOICE && level > self.floor * Self::ABOVE_FLOOR {
                self.hold = Self::HOLD;
            } else {
                self.hold = self.hold.saturating_sub(1);
            }
            let from = self.gate;
            let to = if self.hold > 0 { 1.0 } else { from + (Self::GATE_FLOOR - from) * Self::RELEASE };
            self.gate = to;
            let n = Self::FRAME as f32;
            for (i, frame) in self.out[start..].chunks_exact_mut(ch).enumerate() {
                let g = from + (to - from) * (i as f32 + 1.0) / n;
                for s in frame {
                    *s = (*s * g).clamp(-1.0, 1.0);
                }
            }
        }
        &self.out
    }
}

/// Shared state between the audio callback, the engine and the UI.
pub struct InputShared {
    pub sink: Arc<WavSink>,
    /// Present while noise suppression is on (microphone only).
    denoiser: Mutex<Option<Denoiser>>,
    gain_bits: AtomicU32,
    peak_bits: AtomicU32,
    pub sample_rate: AtomicU32,
    pub channels: AtomicU32,
    pub failed: AtomicBool,
    pub error: Mutex<Option<String>>,
}

impl InputShared {
    pub fn new(gain: f32) -> Arc<Self> {
        Arc::new(Self {
            sink: WavSink::new(),
            denoiser: Mutex::new(None),
            gain_bits: AtomicU32::new(gain.to_bits()),
            peak_bits: AtomicU32::new(0),
            sample_rate: AtomicU32::new(48000),
            channels: AtomicU32::new(1),
            failed: AtomicBool::new(false),
            error: Mutex::new(None),
        })
    }
    pub fn set_gain(&self, g: f32) {
        self.gain_bits.store(g.clamp(0.0, 4.0).to_bits(), Ordering::Relaxed);
    }
    /// Turn noise suppression on or off. Off for rates RNNoise can't handle.
    pub fn set_noise_suppression(&self, on: bool) {
        let on = on && Denoiser::supports_rate(self.sample_rate.load(Ordering::Relaxed));
        let mut d = self.denoiser.lock();
        if on && d.is_none() {
            *d = Some(Denoiser::new(self.channels.load(Ordering::Relaxed) as usize));
        } else if !on {
            *d = None;
        }
    }
    fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }
    /// Peak level since the last call (0..1), for the UI meter.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.swap(0, Ordering::Relaxed))
    }
    fn push_peak(&self, p: f32) {
        let cur = f32::from_bits(self.peak_bits.load(Ordering::Relaxed));
        if p > cur {
            self.peak_bits.store(p.to_bits(), Ordering::Relaxed);
        }
    }

    /// Feed interleaved samples (already f32) from any capture backend.
    pub fn process(&self, data: &[f32], channels: usize) {
        let mut d = self.denoiser.lock();
        match d.as_mut() {
            Some(dn) => {
                if dn.channels != channels.max(1) {
                    *dn = Denoiser::new(channels);
                }
                let out = dn.process(data);
                self.emit(out, channels);
            }
            None => {
                drop(d);
                self.emit(data, channels);
            }
        }
    }

    fn emit(&self, data: &[f32], channels: usize) {
        let g = self.gain();
        let mut peak = 0f32;
        for s in data {
            peak = peak.max((s * g).abs());
        }
        self.push_peak(peak.min(1.0));
        if self.sink.is_armed() {
            self.sink.write(data.iter().map(|s| (s * g).clamp(-1.0, 1.0)), channels);
        }
    }
}

/// A running microphone (or, on Windows, loopback) capture. The cpal stream lives on its own
/// thread because streams are not `Send` on every platform.
pub struct InputCapture {
    pub shared: Arc<InputShared>,
    pub device_name: String,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InputCapture {
    pub fn start_mic(device_id: Option<&str>, gain: f32) -> AppResult<Self> {
        let device = find_input(device_id).ok_or_else(|| AppError::msg("no microphone found"))?;
        let default = device.default_input_config().map_err(|e| AppError::msg(format!("microphone config: {e}")))?;
        // Prefer 48 kHz (what noise suppression is trained on) in the default layout.
        let config = if default.sample_rate() == 48_000 {
            default
        } else {
            device
                .supported_input_configs()
                .ok()
                .and_then(|mut it| it.find_map(|r| (r.channels() == default.channels() && r.sample_format() == default.sample_format()).then(|| r.try_with_sample_rate(48_000)).flatten()))
                .unwrap_or(default)
        };
        Self::start_device(device, config, gain)
    }

    /// System audio through WASAPI loopback on the default output device (Windows).
    #[cfg(target_os = "windows")]
    pub fn start_loopback() -> AppResult<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| AppError::msg("no output device"))?;
        let config = device.default_output_config().map_err(|e| AppError::msg(format!("output config: {e}")))?;
        Self::start_device(device, config, 1.0)
    }

    fn start_device(device: cpal::Device, config: cpal::SupportedStreamConfig, gain: f32) -> AppResult<Self> {
        let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "audio input".into());
        let shared = InputShared::new(gain);
        shared.sample_rate.store(config.sample_rate(), Ordering::Relaxed);
        shared.channels.store(config.channels() as u32, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);
        let sh = shared.clone();
        let st = stop.clone();
        let thread = std::thread::Builder::new().name("audio-input".into()).spawn(move || {
            let fmt = config.sample_format();
            let cfg: cpal::StreamConfig = config.into();
            let ch = cfg.channels as usize;
            let err_sh = sh.clone();
            let on_err = move |e: cpal::Error| {
                log::warn!("audio input error: {e}");
                err_sh.failed.store(true, Ordering::Relaxed);
                *err_sh.error.lock() = Some(e.to_string());
            };
            let s2 = sh.clone();
            let stream = match fmt {
                cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(cfg, move |d, _| s2.process(d, ch), on_err, None),
                cpal::SampleFormat::I16 => {
                    let mut buf = Vec::new();
                    device.build_input_stream::<i16, _, _>(
                        cfg,
                        move |d, _| {
                            buf.clear();
                            buf.extend(d.iter().map(|s| *s as f32 / 32768.0));
                            s2.process(&buf, ch)
                        },
                        on_err,
                        None,
                    )
                }
                cpal::SampleFormat::I32 => {
                    let mut buf = Vec::new();
                    device.build_input_stream::<i32, _, _>(
                        cfg,
                        move |d, _| {
                            buf.clear();
                            buf.extend(d.iter().map(|s| *s as f32 / 2147483648.0));
                            s2.process(&buf, ch)
                        },
                        on_err,
                        None,
                    )
                }
                cpal::SampleFormat::U16 => {
                    let mut buf = Vec::new();
                    device.build_input_stream::<u16, _, _>(
                        cfg,
                        move |d, _| {
                            buf.clear();
                            buf.extend(d.iter().map(|s| (*s as f32 - 32768.0) / 32768.0));
                            s2.process(&buf, ch)
                        },
                        on_err,
                        None,
                    )
                }
                other => {
                    let _ = ready_tx.send(Err(format!("unsupported sample format {other:?}")));
                    return;
                }
            };
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
            let _ = ready_tx.send(Ok(()));
            while !st.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            drop(stream);
        })?;
        match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(())) => {
                log::info!("audio input started: {name}");
                Ok(Self { shared, device_name: name, stop, thread: Some(thread) })
            }
            Ok(Err(e)) => Err(AppError::msg(format!("could not start audio input: {e}"))),
            Err(_) => Err(AppError::msg("audio input did not start (permission prompt pending?)")),
        }
    }

}

impl Drop for InputCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.shared.sink.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steady fan-like noise must be nearly gone once the model has adapted (it learns the
    /// noise during the first seconds, while the microphone previews before recording).
    #[test]
    fn denoiser_suppresses_steady_noise() {
        let n = 48_000 * 6;
        let (mut x, mut lp) = (0x1234_5678u32, 0f32);
        // Low-passed white noise: broadband rumble like a laptop fan.
        let noise: Vec<f32> = (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                lp += (x as f32 / u32::MAX as f32 * 2.0 - 1.0 - lp) * 0.3;
                lp * 0.08
            })
            .collect();
        let mut d = Denoiser::new(1);
        let mut out = Vec::new();
        for chunk in noise.chunks(512) {
            out.extend_from_slice(d.process(chunk));
        }
        assert!(out.len() > n - Denoiser::FRAME * 2);
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        let (before, after) = (rms(&noise[n - 96_000..n - 1_000]), rms(&out[n - 96_000..n - 1_000]));
        assert!(after < before * 0.1, "noise rms {before} -> {after}");
    }

    #[test]
    fn denoiser_keeps_stereo_interleaving_and_length() {
        let mut d = Denoiser::new(2);
        let data = vec![0.1f32; 2 * 1000];
        let a = d.process(&data).len();
        let b = d.process(&data).len();
        // 2000 frames in, 4 full 480-frame blocks out so far, interleaved.
        assert_eq!(a + b, 4 * Denoiser::FRAME * 2);
    }
}
