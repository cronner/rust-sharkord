//! Microphone capture and speaker playback with Opus (48 kHz mono, or stereo for the microphone).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, StreamConfig};

const SAMPLE_RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = 960; // 20 ms at 48 kHz

/// Opus encoding options for the microphone stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicEncodeOptions {
    /// Target bitrate in bits per second (clamped to 64-320 kbit/s).
    pub bitrate_bps: u32,
    /// Send two channels when the input device offers them.
    pub stereo: bool,
}

impl Default for MicEncodeOptions {
    fn default() -> Self {
        MicEncodeOptions {
            bitrate_bps: 128_000,
            stereo: false,
        }
    }
}

/// Microphone processing settings applied before Opus encoding.
#[derive(Debug, Clone, Copy)]
pub struct MicFilterConfig {
    /// High-pass filter + adaptive noise gate/expander.
    pub noise_suppression: bool,
    /// Hard noise gate below `noise_gate_threshold_db`.
    pub noise_gate_enabled: bool,
    pub noise_gate_threshold_db: f32,
    /// Simple automatic gain control.
    pub auto_gain_control: bool,
}

impl Default for MicFilterConfig {
    fn default() -> Self {
        MicFilterConfig {
            noise_suppression: true,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45.0,
            auto_gain_control: true,
        }
    }
}

pub(crate) struct MicFilter {
    config: MicFilterConfig,
    hp_prev_x: f32,
    hp_prev_y: f32,
    noise_floor: f32,
    gate_gain: f32,
    expander_open: bool,
    manual_gate_open: bool,
    agc_gain: f32,
}

impl MicFilter {
    pub(crate) fn new(config: MicFilterConfig) -> Self {
        MicFilter {
            config,
            hp_prev_x: 0.0,
            hp_prev_y: 0.0,
            noise_floor: 0.004,
            gate_gain: 1.0,
            expander_open: false,
            manual_gate_open: false,
            agc_gain: 1.0,
        }
    }

    pub(crate) fn set_config(&mut self, config: MicFilterConfig) {
        self.config = config;
    }

    pub(crate) fn process(&mut self, frame: &mut [f32]) {
        if frame.is_empty() {
            return;
        }
        if !self.config.noise_suppression
            && !self.config.noise_gate_enabled
            && !self.config.auto_gain_control
        {
            return;
        }
        if self.config.noise_suppression {
            // One-pole high-pass (~80 Hz) removes rumble and DC offset.
            let a = 0.9895f32;
            for sample in frame.iter_mut() {
                let x = *sample;
                let y = a * (self.hp_prev_y + x - self.hp_prev_x);
                self.hp_prev_x = x;
                self.hp_prev_y = y;
                *sample = y;
            }
        }
        let mut sum = 0.0f32;
        let mut peak = 0.0f32;
        for sample in frame.iter() {
            sum += *sample * *sample;
            peak = peak.max(sample.abs());
        }
        let rms = (sum / frame.len() as f32).sqrt();

        // Track the background noise floor: follow drops quickly and rise
        // very slowly, so steady background noise raises it but speech does not.
        let floor_coeff = if rms < self.noise_floor { 0.03 } else { 0.0008 };
        self.noise_floor += (rms - self.noise_floor) * floor_coeff;
        self.noise_floor = self.noise_floor.clamp(0.0002, 0.05);

        // Gate with hysteresis so speech starts are not cut off and quiet
        // noise between words stays closed.
        let mut target = 1.0f32;
        if self.config.noise_suppression {
            let floor = self.noise_floor.max(0.0005);
            let close_at = floor * 1.8;
            let open_at = floor * 3.5;
            if rms > open_at {
                self.expander_open = true;
            } else if rms < close_at {
                self.expander_open = false;
            }
            if !self.expander_open {
                target = 0.0;
            }
        }
        if self.config.noise_gate_enabled {
            let threshold = 10.0f32.powf(self.config.noise_gate_threshold_db / 20.0);
            // 6 dB hysteresis around the chosen threshold. This state is kept
            // separate from the expander, so the two filters do not fight each
            // other when both are enabled.
            if rms >= threshold {
                self.manual_gate_open = true;
            } else if rms < threshold * 0.5 {
                self.manual_gate_open = false;
            }
            if !self.manual_gate_open {
                target = 0.0;
            }
        }
        // Fast attack (open) and slower release (close).
        let coeff = if target > self.gate_gain { 0.5 } else { 0.12 };
        self.gate_gain += (target - self.gate_gain) * coeff;
        if target == 0.0 && self.gate_gain < 0.0005 {
            self.gate_gain = 0.0;
        }

        if self.config.auto_gain_control {
            // Only adjust the gain on audible, gated speech, so silence and
            // background noise do not pump the level up.
            let gated = rms * self.gate_gain;
            if self.gate_gain > 0.5 && gated > 0.002 {
                let desired = (0.12 / gated).clamp(0.5, 4.0);
                let agc_coeff = if desired < self.agc_gain { 0.08 } else { 0.015 };
                self.agc_gain += (desired - self.agc_gain) * agc_coeff;
            } else {
                self.agc_gain += (1.0 - self.agc_gain) * 0.01;
            }
        } else {
            self.agc_gain += (1.0 - self.agc_gain) * 0.1;
        }

        // Simple peak limiter: turn the frame down instead of clipping it.
        let mut total = self.gate_gain * self.agc_gain;
        if peak > 1e-6 && peak * total > 0.98 {
            total = 0.98 / peak;
        }
        for sample in frame.iter_mut() {
            *sample = (*sample * total).clamp(-1.0, 1.0);
        }
    }
}

pub struct MicHandle {
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    filters: Arc<Mutex<MicFilterConfig>>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl MicHandle {
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// Change the microphone filters while a call is running.
    pub fn set_filters(&self, config: MicFilterConfig) {
        if let Ok(mut current) = self.filters.lock() {
            *current = config;
        }
    }

    /// Take a device error reported by the audio driver, if any.
    pub fn take_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|mut e| e.take())
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for MicHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Linear resampler from `rate_in` to 48 kHz.
struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
    started: bool,
}

impl Resampler {
    fn new(rate_in: u32) -> Self {
        Resampler {
            step: rate_in as f64 / SAMPLE_RATE as f64,
            pos: 0.0,
            prev: 0.0,
            started: false,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        for &sample in input {
            if !self.started {
                self.started = true;
                self.prev = sample;
                self.pos = 0.0;
            }
            let mut cur = self.pos;
            while cur >= 0.0 && cur < 1.0 {
                out.push(self.prev + (sample - self.prev) * cur as f32);
                cur -= self.step;
            }
            self.pos = cur + 1.0;
            self.prev = sample;
        }
    }
}

fn choose_input(device: &cpal::Device, stereo: bool) -> Result<(SampleFormat, u32, u16), String> {
    if let Ok(ranges) = device.supported_input_configs() {
        let list: Vec<_> = ranges.collect();
        // With stereo input on, prefer a two-channel f32 source at 48 kHz.
        if stereo {
            for r in &list {
                if r.sample_format() == SampleFormat::F32
                    && r.channels() == 2
                    && r.min_sample_rate().0 <= SAMPLE_RATE
                    && r.max_sample_rate().0 >= SAMPLE_RATE
                {
                    return Ok((SampleFormat::F32, SAMPLE_RATE, 2));
                }
            }
            for r in &list {
                if r.channels() == 2
                    && r.min_sample_rate().0 <= SAMPLE_RATE
                    && r.max_sample_rate().0 >= SAMPLE_RATE
                {
                    return Ok((r.sample_format(), SAMPLE_RATE, 2));
                }
            }
        }
        // Prefer f32 mono at 48 kHz.
        for r in &list {
            if r.sample_format() == SampleFormat::F32
                && r.channels() == 1
                && r.min_sample_rate().0 <= SAMPLE_RATE
                && r.max_sample_rate().0 >= SAMPLE_RATE
            {
                return Ok((SampleFormat::F32, SAMPLE_RATE, 1));
            }
        }
        for r in &list {
            if r.min_sample_rate().0 <= SAMPLE_RATE && r.max_sample_rate().0 >= SAMPLE_RATE {
                return Ok((r.sample_format(), SAMPLE_RATE, r.channels()));
            }
        }
        if let Some(r) = list.first() {
            let rate = r.max_sample_rate().0.min(SAMPLE_RATE).max(r.min_sample_rate().0);
            return Ok((r.sample_format(), rate, r.channels()));
        }
    }
    let def = device
        .default_input_config()
        .map_err(|e| tr_fmt!("kunne ikke læse mikrofonopsætning: {e}", "could not read microphone configuration: {e}"))?;
    Ok((def.sample_format(), def.sample_rate().0, def.channels()))
}

/// Resample, filter and Opus-encode microphone samples on a dedicated thread,
/// so the audio driver callback only copies samples and never blocks.
fn mic_encode_thread(
    samples_rx: mpsc::Receiver<Vec<f32>>,
    tx: Sender<Vec<u8>>,
    mut encoder: opus::Encoder,
    rate: u32,
    filters_shared: Arc<Mutex<MicFilterConfig>>,
    initial_filters: MicFilterConfig,
    stereo: bool,
) {
    let mut filter_l = MicFilter::new(initial_filters);
    let mut filter_r = MicFilter::new(initial_filters);
    let mut frame_buf: Vec<f32> = Vec::new();
    let mut out = [0u8; 4000];
    if stereo {
        // Interleaved stereo: resample and filter each channel on its own.
        let mut resampler_l = Resampler::new(rate);
        let mut resampler_r = Resampler::new(rate);
        let mut left_in: Vec<f32> = Vec::new();
        let mut right_in: Vec<f32> = Vec::new();
        let mut left48: Vec<f32> = Vec::new();
        let mut right48: Vec<f32> = Vec::new();
        let mut frame = vec![0.0f32; FRAME_SAMPLES * 2];
        while let Ok(samples) = samples_rx.recv() {
            left_in.clear();
            right_in.clear();
            for pair in samples.chunks_exact(2) {
                left_in.push(pair[0]);
                right_in.push(pair[1]);
            }
            left48.clear();
            right48.clear();
            resampler_l.process(&left_in, &mut left48);
            resampler_r.process(&right_in, &mut right48);
            let n = left48.len().min(right48.len());
            frame_buf.reserve(n * 2);
            for i in 0..n {
                frame_buf.push(left48[i]);
                frame_buf.push(right48[i]);
            }
            while frame_buf.len() >= FRAME_SAMPLES * 2 {
                frame.copy_from_slice(&frame_buf[..FRAME_SAMPLES * 2]);
                frame_buf.drain(..FRAME_SAMPLES * 2);
                // UI settings apply live, also during a call.
                if let Ok(cfg) = filters_shared.lock() {
                    filter_l.set_config(*cfg);
                    filter_r.set_config(*cfg);
                }
                let (left, right) = frame.split_at_mut(FRAME_SAMPLES);
                filter_l.process(left);
                filter_r.process(right);
                if let Ok(n) = encoder.encode_float(&frame, &mut out) {
                    if tx.send(out[..n].to_vec()).is_err() {
                        return;
                    }
                }
            }
        }
        return;
    }
    let mut resampler = Resampler::new(rate);
    let mut mono48: Vec<f32> = Vec::new();
    let mut frame = vec![0.0f32; FRAME_SAMPLES];
    while let Ok(samples) = samples_rx.recv() {
        mono48.clear();
        resampler.process(&samples, &mut mono48);
        frame_buf.extend_from_slice(&mono48);
        while frame_buf.len() >= FRAME_SAMPLES {
            frame.copy_from_slice(&frame_buf[..FRAME_SAMPLES]);
            frame_buf.drain(..FRAME_SAMPLES);
            // UI settings apply live, also during a call.
            if let Ok(cfg) = filters_shared.lock() {
                filter_l.set_config(*cfg);
            }
            filter_l.process(&mut frame);
            if let Ok(n) = encoder.encode_float(&frame, &mut out) {
                if tx.send(out[..n].to_vec()).is_err() {
                    return;
                }
            }
        }
    }
}

/// Start capturing from the default microphone. Sends Opus packets
/// (20 ms, 48 kHz mono, or stereo when `options.stereo` is on and the device
/// has two channels) on `tx`.
pub fn start_mic(
    tx: Sender<Vec<u8>>,
    device_name: Option<String>,
    filters: MicFilterConfig,
    options: MicEncodeOptions,
    initial_muted: bool,
) -> Result<MicHandle, String> {
    let muted = Arc::new(AtomicBool::new(initial_muted));
    let stop = Arc::new(AtomicBool::new(false));
    let filters_shared = Arc::new(Mutex::new(filters));
    let last_error = Arc::new(Mutex::new(None::<String>));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let muted_clone = muted.clone();
    let stop_clone = stop.clone();
    let filters_cb = filters_shared.clone();
    let error_shared = last_error.clone();

    thread::Builder::new()
        .name("sharkord-mic".to_string())
        .spawn(move || {
            let host = cpal::default_host();
            let device = device_name
                .as_deref()
                .filter(|n| !n.is_empty())
                .and_then(|wanted| {
                    host.input_devices().ok().and_then(|mut it| {
                        it.find(|d| d.name().map(|n| n == wanted).unwrap_or(false))
                    })
                })
                .or_else(|| host.default_input_device());
            let Some(device) = device else {
                let _ = ready_tx.send(Err(tr!("ingen mikrofon fundet", "no microphone found").to_string()));
                return;
            };
            let (format, rate, channels) = match choose_input(&device, options.stereo) {
                Ok(v) => v,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let encode_stereo = options.stereo && channels >= 2;
            let opus_channels = if encode_stereo {
                opus::Channels::Stereo
            } else {
                opus::Channels::Mono
            };
            let encoder = opus::Encoder::new(SAMPLE_RATE, opus_channels, opus::Application::Voip)
            .map_err(|e| e.to_string())
            .and_then(|mut enc| {
                let _ = enc.set_bitrate(opus::Bitrate::Bits(
                    options.bitrate_bps.clamp(64_000, 320_000) as i32,
                ));
                let _ = enc.set_inband_fec(true);
                let _ = enc.set_dtx(false);
                Ok(enc)
            });
            let encoder = match encoder {
                Ok(e) => e,
                Err(e) => {
                    let _ = ready_tx.send(Err(tr_fmt!("opus-koder fejl: {e}", "Opus encoder error: {e}")));
                    return;
                }
            };

            // Resampling, filters and Opus encoding run on their own thread so
            // the audio driver callback never blocks on them.
            let (samples_tx, samples_rx) = mpsc::sync_channel::<Vec<f32>>(32);
            let encode_handle = match thread::Builder::new()
                .name("sharkord-mic-encode".to_string())
                .spawn(move || {
                    mic_encode_thread(samples_rx, tx, encoder, rate, filters_cb, filters, encode_stereo)
                })
            {
                Ok(h) => h,
                Err(e) => {
                    let _ = ready_tx.send(Err(tr_fmt!(
                        "kunne ikke starte lydkoder-tråd: {e}",
                        "could not start the audio encoder thread: {e}"
                    )));
                    return;
                }
            };

            let config = StreamConfig {
                channels,
                sample_rate: SampleRate(rate),
                buffer_size: cpal::BufferSize::Default,
            };

            // Hand the samples to the encoder thread: interleaved stereo when
            // stereo is on and the device has two or more channels, otherwise
            // downmixed to mono. A full buffer is dropped: fresh audio matters more.
            let channels_usize = channels as usize;
            let mut mono_scratch: Vec<f32> = Vec::new();
            let mut stereo_scratch: Vec<f32> = Vec::new();
            let mut downmix = move |input: &[f32]| {
                if muted_clone.load(Ordering::Relaxed) {
                    return;
                }
                if encode_stereo {
                    if channels_usize == 2 {
                        let _ = samples_tx.try_send(input.to_vec());
                    } else {
                        stereo_scratch.clear();
                        stereo_scratch.reserve(input.len() / channels_usize * 2);
                        for chunk in input.chunks_exact(channels_usize) {
                            stereo_scratch.push(chunk[0]);
                            stereo_scratch.push(chunk[1]);
                        }
                        let _ = samples_tx.try_send(stereo_scratch.clone());
                    }
                    return;
                }
                if channels_usize <= 1 {
                    let _ = samples_tx.try_send(input.to_vec());
                    return;
                }
                mono_scratch.clear();
                mono_scratch.reserve(input.len() / channels_usize);
                for chunk in input.chunks_exact(channels_usize) {
                    let sum: f32 = chunk.iter().sum();
                    mono_scratch.push(sum / channels_usize as f32);
                }
                let _ = samples_tx.try_send(mono_scratch.clone());
            };

            let stream = match format {
                SampleFormat::F32 => {
                    let err_cb = error_shared.clone();
                    device.build_input_stream(
                        &config,
                        move |data: &[f32], _: &cpal::InputCallbackInfo| downmix(data),
                        move |err: cpal::StreamError| {
                            if let Ok(mut slot) = err_cb.lock() {
                                *slot = Some(err.to_string());
                            }
                        },
                        None,
                    )
                }
                SampleFormat::I16 => {
                    let mut scratch: Vec<f32> = Vec::new();
                    let err_cb = error_shared.clone();
                    device.build_input_stream(
                        &config,
                        move |data: &[i16], _: &cpal::InputCallbackInfo| {
                            scratch.clear();
                            scratch.extend(data.iter().map(|s| *s as f32 / 32768.0));
                            downmix(&scratch);
                        },
                        move |err: cpal::StreamError| {
                            if let Ok(mut slot) = err_cb.lock() {
                                *slot = Some(err.to_string());
                            }
                        },
                        None,
                    )
                }
                SampleFormat::U16 => {
                    let mut scratch: Vec<f32> = Vec::new();
                    let err_cb = error_shared.clone();
                    device.build_input_stream(
                        &config,
                        move |data: &[u16], _: &cpal::InputCallbackInfo| {
                            scratch.clear();
                            scratch.extend(
                                data.iter().map(|s| (*s as f32 - 32768.0) / 32768.0),
                            );
                            downmix(&scratch);
                        },
                        move |err: cpal::StreamError| {
                            if let Ok(mut slot) = err_cb.lock() {
                                *slot = Some(err.to_string());
                            }
                        },
                        None,
                    )
                }
                SampleFormat::F64 => {
                    let mut scratch: Vec<f32> = Vec::new();
                    let err_cb = error_shared.clone();
                    device.build_input_stream(
                        &config,
                        move |data: &[f64], _: &cpal::InputCallbackInfo| {
                            scratch.clear();
                            scratch.extend(data.iter().map(|s| *s as f32));
                            downmix(&scratch);
                        },
                        move |err: cpal::StreamError| {
                            if let Ok(mut slot) = err_cb.lock() {
                                *slot = Some(err.to_string());
                            }
                        },
                        None,
                    )
                }
                SampleFormat::I32 => {
                    let mut scratch: Vec<f32> = Vec::new();
                    let err_cb = error_shared.clone();
                    device.build_input_stream(
                        &config,
                        move |data: &[i32], _: &cpal::InputCallbackInfo| {
                            scratch.clear();
                            scratch.extend(data.iter().map(|s| *s as f32 / 2_147_483_648.0));
                            downmix(&scratch);
                        },
                        move |err: cpal::StreamError| {
                            if let Ok(mut slot) = err_cb.lock() {
                                *slot = Some(err.to_string());
                            }
                        },
                        None,
                    )
                }
                SampleFormat::U32 => {
                    let mut scratch: Vec<f32> = Vec::new();
                    let err_cb = error_shared.clone();
                    device.build_input_stream(
                        &config,
                        move |data: &[u32], _: &cpal::InputCallbackInfo| {
                            scratch.clear();
                            scratch.extend(data.iter().map(|s| {
                                (*s as f64 - 2_147_483_648.0) as f32 / 2_147_483_648.0
                            }));
                            downmix(&scratch);
                        },
                        move |err: cpal::StreamError| {
                            if let Ok(mut slot) = err_cb.lock() {
                                *slot = Some(err.to_string());
                            }
                        },
                        None,
                    )
                }
                other => {
                    let _ = ready_tx.send(Err(tr_fmt!(
                        "mikrofonens sampleformat understøttes ikke: {other:?}", "microphone sample format is not supported: {other:?}"
                    )));
                    return;
                }
            };
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    let _ = ready_tx.send(Err(tr_fmt!("kunne ikke åbne mikrofon: {e}", "could not open microphone: {e}")));
                    return;
                }
            };
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(tr_fmt!("kunne ikke starte mikrofon: {e}", "could not start microphone: {e}")));
                return;
            }
            let _ = ready_tx.send(Ok(()));

            while !stop_clone.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(50));
            }
            drop(stream);
            let _ = encode_handle.join();
        })
        .map_err(|e| tr_fmt!("kunne ikke starte mikrofontråd: {e}", "could not start microphone thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(MicHandle {
            muted,
            stop,
            filters: filters_shared,
            last_error,
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(tr!("mikrofonen svarede ikke", "the microphone did not respond").to_string()),
    }
}

struct StreamBuf {
    q: VecDeque<f32>,
    pos: f64,
    last: Instant,
}

/// Simple PCM player for video attachments. Samples are interleaved f32 at the device rate.
pub struct PcmPlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    paused: Arc<AtomicBool>,
    sample_rate: u32,
    channels: u16,
    _stop_tx: Sender<()>,
}

impl PcmPlayer {
    pub fn new() -> Result<(Self, u32, u16), String> {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let paused = Arc::new(AtomicBool::new(false));
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, u16), String>>();
        let queue_out = queue.clone();
        let paused_out = paused.clone();
        thread::Builder::new()
            .name("sharkord-video-audio".to_string())
            .spawn(move || {
                let host = cpal::default_host();
                let Some(device) = host.default_output_device() else {
                    let _ = ready_tx.send(Err(tr!("ingen højttaler fundet", "no speaker found").to_string()));
                    return;
                };
                let def = match device.default_output_config() {
                    Ok(d) => d,
                    Err(e) => {
                        let _ = ready_tx.send(Err(tr_fmt!(
                            "kunne ikke læse højttaleropsætning: {e}", "could not read speaker configuration: {e}"
                        )));
                        return;
                    }
                };
                let rate = def.sample_rate().0;
                let channels = def.channels();
                let format = def.sample_format();
                let config = StreamConfig {
                    channels,
                    sample_rate: SampleRate(rate),
                    buffer_size: cpal::BufferSize::Default,
                };
                let mix = move |out: &mut [f32]| {
                    if paused_out.load(Ordering::Relaxed) {
                        for s in out.iter_mut() {
                            *s = 0.0;
                        }
                        return;
                    }
                    if let Ok(mut q) = queue_out.lock() {
                        for s in out.iter_mut() {
                            *s = q.pop_front().unwrap_or(0.0);
                        }
                    } else {
                        for s in out.iter_mut() {
                            *s = 0.0;
                        }
                    }
                };
                let err_fn = |err| eprintln!("{}", tr_fmt!("video-lydfejl: {err}", "video audio error: {err}"));
                let stream: Result<cpal::Stream, String> = match format {
                    SampleFormat::F32 => device
                        .build_output_stream(
                            &config,
                            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| mix(data),
                            err_fn,
                            None,
                        )
                        .map_err(|e| tr_fmt!("kunne ikke åbne højttaler: {e}", "could not open speaker: {e}")),
                    SampleFormat::I16 => {
                        let mut scratch: Vec<f32> = Vec::new();
                        device
                            .build_output_stream(
                                &config,
                                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                                    scratch.resize(data.len(), 0.0);
                                    mix(&mut scratch);
                                    for (dst, src) in data.iter_mut().zip(scratch.iter()) {
                                        *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                                    }
                                },
                                err_fn,
                                None,
                            )
                            .map_err(|e| tr_fmt!("kunne ikke åbne højttaler: {e}", "could not open speaker: {e}"))
                    }
                    SampleFormat::U16 => {
                        let mut scratch: Vec<f32> = Vec::new();
                        device
                            .build_output_stream(
                                &config,
                                move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                                    scratch.resize(data.len(), 0.0);
                                    mix(&mut scratch);
                                    for (dst, src) in data.iter_mut().zip(scratch.iter()) {
                                        *dst = ((src.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
                                    }
                                },
                                err_fn,
                                None,
                            )
                            .map_err(|e| tr_fmt!("kunne ikke åbne højttaler: {e}", "could not open speaker: {e}"))
                    }
                    other => Err(tr_fmt!(
                        "højttalerens sampleformat understøttes ikke: {other:?}", "speaker sample format is not supported: {other:?}"
                    )),
                };
                let stream = match stream {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(tr_fmt!("kunne ikke starte højttaler: {e}", "could not start speaker: {e}")));
                    return;
                }
                let _ = ready_tx.send(Ok((rate, channels)));
                let _ = stop_rx.recv();
                drop(stream);
            })
            .map_err(|e| tr_fmt!("kunne ikke starte video-lydtråd: {e}", "could not start video audio thread: {e}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok((rate, channels))) => Ok((
                PcmPlayer {
                    queue,
                    paused,
                    sample_rate: rate,
                    channels,
                    _stop_tx: stop_tx,
                },
                rate,
                channels,
            )),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(tr!("højttaleren svarede ikke", "the speaker did not respond").to_string()),
        }
    }

    pub fn push(&self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        if let Ok(mut q) = self.queue.lock() {
            q.extend(samples.iter().copied());
            let max = (self.sample_rate as usize) * (self.channels as usize) * 2;
            if q.len() > max {
                let excess = q.len() - max;
                let _ = q.drain(..excess);
            }
        }
    }

    pub fn buffered_ms(&self) -> u32 {
        let frames = self.queue.lock().map(|q| q.len()).unwrap_or(0)
            / (self.channels.max(1) as usize);
        (frames as u64 * 1000 / self.sample_rate.max(1) as u64) as u32
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
    }
}

/// Playback gain for one stream key; streams without a stored gain play at 1.0.
fn stream_gain(gains: &HashMap<String, f32>, stream: &str) -> f32 {
    gains.get(stream).copied().unwrap_or(1.0)
}

/// Store the playback gain for one stream key, clamped to 0.0-2.0.
/// A gain of 1.0 removes the entry so the stream uses the default.
fn apply_stream_volume(gains: &mut HashMap<String, f32>, stream: &str, volume: f32) {
    let volume = volume.clamp(0.0, 2.0);
    if (volume - 1.0).abs() < 0.005 {
        gains.remove(stream);
    } else {
        gains.insert(stream.to_string(), volume);
    }
}

/// Speaker playback. Decodes Opus packets per remote stream and mixes them.
pub struct AudioPlayer {
    payload_tx: SyncSender<(String, Vec<u8>)>,
    muted: Arc<AtomicBool>,
    /// Per-stream playback gain, keyed like the stream keys in the ring map.
    gains: Arc<Mutex<HashMap<String, f32>>>,
    last_error: Arc<Mutex<Option<String>>>,
    _stop_tx: Sender<()>,
}

impl AudioPlayer {
    pub fn new(device_name: Option<String>) -> Result<Self, String> {
        let muted = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(None::<String>));
        let ring: Arc<Mutex<HashMap<String, StreamBuf>>> = Arc::new(Mutex::new(HashMap::new()));
        let gains: Arc<Mutex<HashMap<String, f32>>> = Arc::new(Mutex::new(HashMap::new()));
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let muted_out = muted.clone();
        let ring_out = ring.clone();
        let gains_out = gains.clone();
        let error_out = last_error.clone();

        thread::Builder::new()
            .name("sharkord-speaker".to_string())
            .spawn(move || {
                let host = cpal::default_host();
                let device = device_name
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .and_then(|wanted| {
                        host.output_devices().ok().and_then(|mut it| {
                            it.find(|d| d.name().map(|n| n == wanted).unwrap_or(false))
                        })
                    })
                    .or_else(|| host.default_output_device());
                let Some(device) = device else {
                    let _ = ready_tx.send(Err(tr!("ingen højttaler fundet", "no speaker found").to_string()));
                    return;
                };
                let def = match device.default_output_config() {
                    Ok(d) => d,
                    Err(e) => {
                        let _ = ready_tx.send(Err(tr_fmt!(
                            "kunne ikke læse højttaleropsætning: {e}", "could not read speaker configuration: {e}"
                        )));
                        return;
                    }
                };
                let mut rate = def.sample_rate().0;
                let mut channels = def.channels();
                let format = def.sample_format();

                // Try 48 kHz stereo when supported.
                if let Ok(ranges) = device.supported_output_configs() {
                    let list: Vec<_> = ranges.collect();
                    if let Some(r) = list.iter().find(|r| {
                        r.sample_format() == SampleFormat::F32
                            && r.channels() == 2
                            && r.min_sample_rate().0 <= SAMPLE_RATE
                            && r.max_sample_rate().0 >= SAMPLE_RATE
                    }) {
                        rate = SAMPLE_RATE;
                        channels = r.channels();
                    } else if let Some(r) = list.iter().find(|r| {
                        r.min_sample_rate().0 <= SAMPLE_RATE
                            && r.max_sample_rate().0 >= SAMPLE_RATE
                    }) {
                        rate = SAMPLE_RATE;
                        channels = r.channels();
                    }
                }
                let config = StreamConfig {
                    channels,
                    sample_rate: SampleRate(rate),
                    buffer_size: cpal::BufferSize::Default,
                };
                let channels_usize = channels as usize;
                let step = rate as f64 / SAMPLE_RATE as f64;

                // Reused between callbacks so the realtime thread does not allocate.
                let mut mixed: Vec<f32> = Vec::new();
                let mut mix = move |out: &mut [f32]| {
                    let frames = out.len() / channels_usize.max(1);
                    if muted_out.load(Ordering::Relaxed) {
                        // Still consume a bit so latency does not grow while muted.
                        if let Ok(mut map) = ring_out.lock() {
                            for b in map.values_mut() {
                                let drop_n = frames.min(b.q.len());
                                let _ = b.q.drain(..drop_n);
                            }
                        }
                        for s in out.iter_mut() {
                            *s = 0.0;
                        }
                        return;
                    }
                    mixed.clear();
                    mixed.resize(frames, 0.0);
                    if let Ok(mut map) = ring_out.lock() {
                        let gains = gains_out.lock().unwrap_or_else(|e| e.into_inner());
                        for (key, b) in map.iter_mut() {
                            let gain = stream_gain(&gains, key);
                            if step == 1.0 {
                                for dst in mixed.iter_mut() {
                                    if let Some(v) = b.q.pop_front() {
                                        *dst += v * gain;
                                    }
                                }
                            } else {
                                for dst in mixed.iter_mut() {
                                    while b.q.len() < 2 {
                                        b.q.push_back(0.0);
                                    }
                                    let idx = b.pos.floor() as usize;
                                    while b.q.len() <= idx + 1 {
                                        b.q.push_back(0.0);
                                    }
                                    let frac = (b.pos - idx as f64) as f32;
                                    let a = b.q.get(idx).copied().unwrap_or(0.0);
                                    let next = b.q.get(idx + 1).copied().unwrap_or(a);
                                    *dst += (a + (next - a) * frac) * gain;
                                    b.pos += step;
                                    let consume = b.pos.floor() as usize;
                                    if consume > 0 {
                                        let take = consume.min(b.q.len());
                                        let _ = b.q.drain(..take);
                                        b.pos -= consume as f64;
                                    }
                                }
                            }
                        }
                    }
                    for i in 0..frames {
                        let v = mixed[i].clamp(-1.0, 1.0);
                        let base = i * channels_usize;
                        for c in 0..channels_usize {
                            if base + c < out.len() {
                                out[base + c] = v;
                            }
                        }
                    }
                };

                let err_fn = move |err: cpal::StreamError| {
                    eprintln!("{}", tr_fmt!("højttalerfejl: {err}", "speaker error: {err}"));
                    if let Ok(mut slot) = error_out.lock() {
                        *slot = Some(err.to_string());
                    }
                };
                let stream: Result<cpal::Stream, String> = match format {
                    SampleFormat::F32 => device
                        .build_output_stream(
                            &config,
                            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| mix(data),
                            err_fn,
                            None,
                        )
                        .map_err(|e| tr_fmt!("kunne ikke åbne højttaler: {e}", "could not open speaker: {e}")),
                    SampleFormat::I16 => {
                        let mut scratch: Vec<f32> = Vec::new();
                        device
                            .build_output_stream(
                                &config,
                                move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                                    scratch.resize(data.len(), 0.0);
                                    mix(&mut scratch);
                                    for (dst, src) in data.iter_mut().zip(scratch.iter()) {
                                        *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                                    }
                                },
                                err_fn,
                                None,
                            )
                            .map_err(|e| tr_fmt!("kunne ikke åbne højttaler: {e}", "could not open speaker: {e}"))
                    }
                    SampleFormat::U16 => {
                        let mut scratch: Vec<f32> = Vec::new();
                        device
                            .build_output_stream(
                                &config,
                                move |data: &mut [u16], _: &cpal::OutputCallbackInfo| {
                                    scratch.resize(data.len(), 0.0);
                                    mix(&mut scratch);
                                    for (dst, src) in data.iter_mut().zip(scratch.iter()) {
                                        *dst = ((src.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16;
                                    }
                                },
                                err_fn,
                                None,
                            )
                            .map_err(|e| tr_fmt!("kunne ikke åbne højttaler: {e}", "could not open speaker: {e}"))
                    }
                    other => Err(tr_fmt!(
                        "højttalerens sampleformat understøttes ikke: {other:?}", "speaker sample format is not supported: {other:?}"
                    )),
                };
                let stream = match stream {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(tr_fmt!("kunne ikke starte højttaler: {e}", "could not start speaker: {e}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                // Keep the stream alive until the player is dropped.
                let _ = stop_rx.recv();
                drop(stream);
            })
            .map_err(|e| tr_fmt!("kunne ikke starte højttalertråd: {e}", "could not start speaker thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(tr!("højttaleren svarede ikke", "the speaker did not respond").to_string()),
        }

        let (payload_tx, payload_rx) = mpsc::sync_channel::<(String, Vec<u8>)>(256);
        let ring_dec = ring;
        thread::Builder::new()
            .name("sharkord-opus-decode".to_string())
            .spawn(move || {
                let mut decoders: HashMap<String, opus::Decoder> = HashMap::new();
                let mut pcm = vec![0f32; 5760];
                while let Ok((stream, packet)) = payload_rx.recv() {
                    let decoder = match decoders.entry(stream.clone()) {
                        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::hash_map::Entry::Vacant(e) => {
                            match opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono) {
                                Ok(d) => e.insert(d),
                                Err(err) => {
                                    eprintln!("{}", tr_fmt!("opus-dekoder fejl: {err}", "Opus decoder error: {err}"));
                                    continue;
                                }
                            }
                        }
                    };
                    let n = match decoder.decode_float(&packet, &mut pcm, false) {
                        Ok(n) => n,
                        Err(_) => continue,
                    };
                    if n == 0 {
                        continue;
                    }
                    let now = Instant::now();
                    if let Ok(mut map) = ring_dec.lock() {
                        let buf = map.entry(stream).or_insert_with(|| StreamBuf {
                            q: VecDeque::new(),
                            pos: 0.0,
                            last: now,
                        });
                        buf.q.extend(pcm[..n].iter().copied());
                        buf.last = now;
                        // Limit buffer to about 300 ms; drop the oldest audio.
                        let max_len = (SAMPLE_RATE as usize) * 3 / 10;
                        if buf.q.len() > max_len {
                            let excess = buf.q.len() - max_len;
                            let _ = buf.q.drain(..excess);
                        }
                        map.retain(|_, b| now.duration_since(b.last) < Duration::from_secs(15));
                        decoders.retain(|stream_key, _| map.contains_key(stream_key));
                    }
                }
            })
            .map_err(|e| tr_fmt!("kunne ikke starte dekodertråd: {e}", "could not start decoder thread: {e}"))?;

        Ok(AudioPlayer {
            payload_tx,
            muted,
            gains,
            last_error,
            _stop_tx: stop_tx,
        })
    }

    /// Decode and queue one Opus packet (mono 48 kHz).
    #[allow(dead_code)]
    pub fn push_opus(&self, payload: &[u8]) {
        self.push_opus_for("default", payload);
    }

    /// Decode and queue one Opus packet for a specific remote stream.
    pub fn push_opus_for(&self, stream: &str, payload: &[u8]) {
        if payload.is_empty() {
            return;
        }
        // Never block the network thread: if the decoder falls behind, drop
        // the newest packet instead of growing memory without limit.
        let _ = self.payload_tx.try_send((stream.to_string(), payload.to_vec()));
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// Set the playback gain (0.0-2.0) for one remote stream key.
    pub fn set_stream_volume(&self, stream: &str, volume: f32) {
        if let Ok(mut map) = self.gains.lock() {
            apply_stream_volume(&mut map, stream, volume);
        }
    }

    /// Take a speaker device error reported by the audio driver, if any.
    pub fn take_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|mut e| e.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_roundtrip() {
        let mut enc =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)
                .expect("encoder");
        enc.set_bitrate(opus::Bitrate::Bits(40_000)).unwrap();
        enc.set_inband_fec(true).unwrap();
        let mut dec = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono).expect("decoder");
        let mut total_samples = 0usize;
        let mut sum_sq = 0.0f64;
        let mut phase = 0.0f64;
        let mut pcm = vec![0f32; 5760];
        for _ in 0..50 {
            let frame: Vec<f32> = (0..FRAME_SAMPLES)
                .map(|_| {
                    let v = (phase * std::f64::consts::TAU).sin() as f32 * 0.5;
                    phase += 440.0 / SAMPLE_RATE as f64;
                    v
                })
                .collect();
            let mut out = [0u8; 400];
            let n = enc.encode_float(&frame, &mut out).expect("encode");
            let decoded = dec
                .decode_float(&out[..n], &mut pcm, false)
                .expect("decode");
            assert!(decoded > 0);
            for &s in &pcm[..decoded] {
                sum_sq += (s as f64) * (s as f64);
            }
            total_samples += decoded;
        }
        let rms = (sum_sq / total_samples as f64).sqrt();
        assert!(rms > 0.05, "rms too low: {rms}");
    }

    #[test]
    fn mic_encode_thread_emits_opus_packets() {
        let encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)
                .expect("encoder");
        let (samples_tx, samples_rx) = mpsc::channel::<Vec<f32>>();
        let (pkt_tx, pkt_rx) = mpsc::channel::<Vec<u8>>();
        let filters = Arc::new(Mutex::new(MicFilterConfig::default()));
        let handle = thread::spawn(move || {
            mic_encode_thread(
                samples_rx,
                pkt_tx,
                encoder,
                SAMPLE_RATE,
                filters,
                MicFilterConfig::default(),
                false,
            )
        });
        let samples: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|i| (i as f32 * 0.05).sin() * 0.3)
            .collect();
        samples_tx.send(samples.clone()).unwrap();
        samples_tx.send(samples).unwrap();
        let first = pkt_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first packet");
        let second = pkt_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("second packet");
        assert!(!first.is_empty() && !second.is_empty());
        drop(samples_tx);
        drop(pkt_rx);
        handle.join().unwrap();
    }

    #[test]
    fn mic_encode_thread_emits_stereo_packets() {
        let encoder =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Stereo, opus::Application::Voip)
                .expect("encoder");
        let (samples_tx, samples_rx) = mpsc::channel::<Vec<f32>>();
        let (pkt_tx, pkt_rx) = mpsc::channel::<Vec<u8>>();
        let filters = Arc::new(Mutex::new(MicFilterConfig {
            noise_suppression: false,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45.0,
            auto_gain_control: false,
        }));
        let handle = thread::spawn(move || {
            mic_encode_thread(
                samples_rx,
                pkt_tx,
                encoder,
                SAMPLE_RATE,
                filters,
                MicFilterConfig {
                    noise_suppression: false,
                    noise_gate_enabled: false,
                    noise_gate_threshold_db: -45.0,
                    auto_gain_control: false,
                },
                true,
            )
        });
        // Interleaved stereo: 440 Hz left, 880 Hz right.
        let samples: Vec<f32> = (0..FRAME_SAMPLES)
            .flat_map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
                [
                    (t * 440.0 * std::f32::consts::TAU).sin() * 0.3,
                    (t * 880.0 * std::f32::consts::TAU).sin() * 0.3,
                ]
            })
            .collect();
        samples_tx.send(samples).unwrap();
        let packet = pkt_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("stereo packet");
        assert!(!packet.is_empty());
        // Opus reports decoded samples per channel; stereo gives two channels
        // of interleaved samples in pcm.
        let mut dec = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo).expect("decoder");
        let mut pcm = vec![0f32; 5760];
        let decoded = dec.decode_float(&packet, &mut pcm, false).expect("decode");
        assert_eq!(decoded, FRAME_SAMPLES);
        assert!(pcm[..decoded * 2].iter().any(|s| s.abs() > 0.01));
        drop(samples_tx);
        drop(pkt_rx);
        handle.join().unwrap();
    }

    #[test]
    fn stream_gain_is_per_stream_and_clamped() {
        let mut gains = HashMap::new();
        assert_eq!(stream_gain(&gains, "audio:1"), 1.0);

        apply_stream_volume(&mut gains, "audio:1", 0.5);
        apply_stream_volume(&mut gains, "audio:2", 1.5);
        assert_eq!(stream_gain(&gains, "audio:1"), 0.5);
        assert_eq!(stream_gain(&gains, "audio:2"), 1.5);
        assert_eq!(stream_gain(&gains, "audio:3"), 1.0);

        apply_stream_volume(&mut gains, "audio:4", 9.0);
        apply_stream_volume(&mut gains, "audio:5", -3.0);
        assert_eq!(stream_gain(&gains, "audio:4"), 2.0);
        assert_eq!(stream_gain(&gains, "audio:5"), 0.0);

        // Setting 100 % removes the entry; other streams keep their gain.
        apply_stream_volume(&mut gains, "audio:1", 1.0);
        assert!(!gains.contains_key("audio:1"));
        assert_eq!(stream_gain(&gains, "audio:1"), 1.0);
        assert_eq!(stream_gain(&gains, "audio:2"), 1.5);
    }

    #[test]
    fn mic_and_player_are_safe_to_try() {
        let (tx, _rx) = mpsc::channel();
        match start_mic(
            tx,
            None,
            MicFilterConfig::default(),
            MicEncodeOptions::default(),
            false,
        ) {
            Ok(handle) => {
                handle.set_muted(true);
                handle.stop();
            }
            Err(e) => eprintln!("mikrofon ikke tilgængelig i test: {e}"),
        }
        match AudioPlayer::new(None) {
            Ok(player) => {
                player.set_muted(true);
                player.push_opus(&[0xF8, 0xFF, 0xFE]);
            }
            Err(e) => eprintln!("højttaler ikke tilgængelig i test: {e}"),
        }
    }
}


#[cfg(test)]
mod filter_tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    #[test]
    fn mic_filter_toggle_works() {
        // Noise filter off: samples pass through unchanged.
        let mut off = MicFilter::new(MicFilterConfig {
            noise_suppression: false,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45.0,
            auto_gain_control: false,
        });
        let mut frame: Vec<f32> = (0..960)
            .map(|i| (i as f32 * 0.05).sin() * 0.2)
            .collect();
        let original = frame.clone();
        off.process(&mut frame);
        assert_eq!(frame, original, "filter off must not change samples");

        // Noise filter on: steady quiet noise is attenuated.
        let mut on = MicFilter::new(MicFilterConfig {
            noise_suppression: true,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45.0,
            auto_gain_control: false,
        });
        let quiet: Vec<f32> = (0..960).map(|i| ((i * 37) % 11) as f32 * 0.0004 - 0.002).collect();
        let mut last = quiet.clone();
        for _ in 0..20 {
            last = quiet.clone();
            on.process(&mut last);
        }
        assert!(
            rms(&last) < rms(&quiet) * 0.5,
            "quiet noise should be attenuated: in={} out={}",
            rms(&quiet),
            rms(&last)
        );

        // Loud speech-like signal opens the gate again.
        let loud: Vec<f32> = (0..960)
            .map(|i| (i as f32 * 0.12).sin() * 0.25)
            .collect();
        for _ in 0..10 {
            last = loud.clone();
            on.process(&mut last);
        }
        assert!(rms(&last) > 0.05, "loud signal should pass: {}", rms(&last));
    }

    #[test]
    fn noise_gate_threshold_works() {
        let mut gate = MicFilter::new(MicFilterConfig {
            noise_suppression: false,
            noise_gate_enabled: true,
            noise_gate_threshold_db: -20.0,
            auto_gain_control: false,
        });
        let quiet: Vec<f32> = (0..960).map(|i| (i as f32 * 0.1).sin() * 0.01).collect();
        let mut out = quiet.clone();
        for _ in 0..30 {
            out = quiet.clone();
            gate.process(&mut out);
        }
        assert!(rms(&out) < 0.002, "quiet signal should be gated: {}", rms(&out));

        let loud: Vec<f32> = (0..960).map(|i| (i as f32 * 0.1).sin() * 0.3).collect();
        for _ in 0..10 {
            out = loud.clone();
            gate.process(&mut out);
        }
        assert!(rms(&out) > 0.1, "loud signal should pass gate: {}", rms(&out));
    }

    #[test]
    fn mic_filter_agc_limiter_avoids_clipping() {
        let mut f = MicFilter::new(MicFilterConfig {
            noise_suppression: false,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45.0,
            auto_gain_control: true,
        });
        // Let the AGC boost a quiet voice, so its gain is well above 1.
        let quiet: Vec<f32> = (0..960).map(|i| (i as f32 * 0.12).sin() * 0.02).collect();
        for _ in 0..120 {
            let mut q = quiet.clone();
            f.process(&mut q);
        }
        // A sudden loud frame must be turned down smoothly by the limiter,
        // not hard-clipped at 1.0 (which the final clamp would do without it).
        let loud: Vec<f32> = (0..960).map(|i| (i as f32 * 0.12).sin() * 0.9).collect();
        let mut out = loud.clone();
        f.process(&mut out);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(
            peak > 0.9 && peak <= 0.981,
            "limiter should hold the peak just below clipping: {peak}"
        );
    }
}
