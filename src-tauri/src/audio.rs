//! Microphone capture (cpal, all platforms), level metering, and the WAV sink used by both
//! the microphone and system-audio captures while a segment is recording.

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

/// Shared state between the audio callback, the engine and the UI.
pub struct InputShared {
    pub sink: Arc<WavSink>,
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
        let config = device.default_input_config().map_err(|e| AppError::msg(format!("microphone config: {e}")))?;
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
