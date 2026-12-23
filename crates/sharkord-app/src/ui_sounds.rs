//! Short local sound effects for the UI.
//!
//! The mute and unmute tones are synthesized in memory as 48 kHz mono PCM.
//! They play on the speaker selected in settings through cpal, with Windows'
//! default output (`winmm` `PlaySoundW`) as a fallback. This path is separate
//! from call audio so the feedback is heard right away and while muted.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};

const SAMPLE_RATE: u32 = 48_000;
const AMPLITUDE: f32 = 0.24;

/// Length of each cue in milliseconds, like the web client's 60 ms tones.
const TONE_MS: u32 = 60;

/// Which control a cue belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedbackKind {
    Microphone,
    Sound,
}

/// Cache slot and frequency for a cue. The four frequencies match the web
/// client's own-user mute/unmute cues.
fn cue(kind: FeedbackKind, muted: bool) -> (usize, f32) {
    match (kind, muted) {
        (FeedbackKind::Microphone, true) => (0, 350.0),
        (FeedbackKind::Microphone, false) => (1, 500.0),
        (FeedbackKind::Sound, true) => (2, 450.0),
        (FeedbackKind::Sound, false) => (3, 650.0),
    }
}

/// Frequency of the tone for a toggle, or `None` when sounds are off.
pub fn feedback_frequency(enabled: bool, kind: FeedbackKind, muted: bool) -> Option<f32> {
    enabled.then(|| cue(kind, muted).1)
}

/// Build a 16-bit mono PCM WAV with one sine tone.
fn build_wav(freq: f32, duration_ms: u32) -> Vec<u8> {
    let count = (SAMPLE_RATE as u64 * duration_ms as u64 / 1000) as usize;
    let attack = (SAMPLE_RATE as f32 * 0.006).max(1.0);
    let release = (SAMPLE_RATE as f32 * 0.028).max(1.0);
    let mut samples: Vec<i16> = Vec::with_capacity(count);
    for i in 0..count {
        // Smooth attack and release so the tone starts and ends without clicks.
        let edge = ((i as f32 + 1.0) / attack)
            .min(((count - i) as f32) / release)
            .clamp(0.0, 1.0);
        let envelope = edge * edge * (3.0 - 2.0 * edge);
        let t = i as f32 / SAMPLE_RATE as f32;
        let phase = std::f32::consts::TAU * freq * t;
        let wave = phase.sin() + 0.12 * (phase * 2.0).sin();
        samples.push((wave * envelope * AMPLITUDE * i16::MAX as f32) as i16);
    }

    let data_len = samples.len() * 2;
    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

/// WAV bytes as little-endian 16-bit words for the `PCWSTR` memory pointer
/// required by `PlaySoundW` with `SND_MEMORY`.
fn wav_words(wav: &[u8]) -> Vec<u16> {
    wav.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect()
}

/// PCM payload of a WAV built by `build_wav`, as mono `f32` samples.
fn pcm_samples(wav: &[u8]) -> Vec<f32> {
    wav.get(44..)
        .unwrap_or(&[])
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair) as f32 / 32768.0)
        .collect()
}

struct Tone {
    wav: Vec<u16>,
    samples: Vec<f32>,
}

fn tone(kind: FeedbackKind, muted: bool) -> &'static Tone {
    static TONES: [OnceLock<Tone>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    let (slot, freq) = cue(kind, muted);
    TONES[slot].get_or_init(|| {
        let wav_bytes = build_wav(freq, TONE_MS);
        Tone {
            wav: wav_words(&wav_bytes),
            samples: pcm_samples(&wav_bytes),
        }
    })
}

/// Play the mute or unmute cue for the microphone or the sound when enabled.
/// `playback_id` is the output device chosen in settings; an empty id or a
/// missing device uses the system default.
pub fn play_voice_feedback(
    enabled: bool,
    kind: FeedbackKind,
    muted: bool,
    playback_id: &str,
) {
    if feedback_frequency(enabled, kind, muted).is_none() {
        return;
    }
    let tone = tone(kind, muted);
    let fallback: &'static [u16] = &tone.wav;
    let device = playback_id.to_string();
    let samples = tone.samples.clone();
    let spawned = std::thread::Builder::new()
        .name("sharkord-ui-sound".to_string())
        .spawn(move || {
            if play_on_device(&device, &samples).is_err() {
                play_fallback(fallback);
            }
        });
    if spawned.is_err() {
        play_fallback(fallback);
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    samples: Arc<Vec<f32>>,
    channels: usize,
    step: f64,
    done: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let total = samples.len();
    let channels = channels.max(1);
    let mut pos = 0.0f64;
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            if done.load(Ordering::Relaxed) {
                for sample in data.iter_mut() {
                    *sample = T::from_sample(0.0f32);
                }
                return;
            }
            let frames = data.len() / channels;
            for frame in 0..frames {
                let value = if pos < total as f64 {
                    let i = pos as usize;
                    let j = (i + 1).min(total - 1);
                    let frac = (pos - i as f64) as f32;
                    samples[i] + (samples[j] - samples[i]) * frac
                } else {
                    0.0
                };
                let base = frame * channels;
                for c in 0..channels {
                    if base + c < data.len() {
                        data[base + c] = T::from_sample(value);
                    }
                }
                pos += step;
            }
            if pos >= total as f64 {
                done.store(true, Ordering::Relaxed);
            }
        },
        move |_err: cpal::StreamError| {},
        None,
    )
}

/// Play on the chosen output device with cpal, resampling 48 kHz mono to the
/// device format. Returns an error when the device cannot open the stream.
fn play_on_device(device_name: &str, samples: &[f32]) -> Result<(), String> {
    let host = cpal::default_host();
    let device = if device_name.is_empty() {
        host.default_output_device()
    } else {
        host.output_devices()
            .ok()
            .and_then(|mut devices| {
                devices.find(|d| d.name().map(|n| n == device_name).unwrap_or(false))
            })
            .or_else(|| host.default_output_device())
    };
    let Some(device) = device else {
        return Err("no output device".to_string());
    };
    let supported = device
        .default_output_config()
        .map_err(|e| e.to_string())?;
    let rate = supported.sample_rate().0.max(1);
    let channels = supported.channels() as usize;
    let config = StreamConfig {
        channels: supported.channels(),
        sample_rate: cpal::SampleRate(rate),
        buffer_size: cpal::BufferSize::Default,
    };
    let sample_count = samples.len();
    let samples = Arc::new(samples.to_vec());
    let done = Arc::new(AtomicBool::new(false));
    let step = SAMPLE_RATE as f64 / rate as f64;
    let done_cb = done.clone();
    let format = supported.sample_format();
    if !matches!(format, SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16) {
        return Err(format!("unsupported sample format: {format:?}"));
    }
    let stream = match format {
        SampleFormat::F32 => build_stream::<f32>(&device, &config, samples, channels, step, done_cb),
        SampleFormat::I16 => build_stream::<i16>(&device, &config, samples, channels, step, done_cb),
        SampleFormat::U16 => build_stream::<u16>(&device, &config, samples, channels, step, done_cb),
        _ => unreachable!(),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    let duration_ms = sample_count as u64 * 1000 / SAMPLE_RATE as u64;
    let deadline = Instant::now() + Duration::from_millis(duration_ms + 400);
    while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    // Let samples already handed to the device finish before closing it.
    std::thread::sleep(Duration::from_millis(70));
    drop(stream);
    Ok(())
}

#[cfg(windows)]
fn play_fallback(words: &'static [u16]) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    // SAFETY: `words` is a static UTF-16 WAV buffer that lives for the whole
    // process, as SND_MEMORY with SND_ASYNC requires.
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(words.as_ptr()),
            HMODULE::default(),
            SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
        );
    }
}

#[cfg(not(windows))]
fn play_fallback(_words: &'static [u16]) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_count(wav: &[u8]) -> usize {
        let data = &wav[40..];
        let bytes = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
        bytes / 2
    }

    #[test]
    fn wav_has_valid_header_and_audible_samples() {
        let wav = build_wav(440.0, 80);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(&wav[36..40], b"data");
        let samples = sample_count(&wav);
        assert_eq!(samples, (SAMPLE_RATE as usize * 80) / 1000);
        assert_eq!(wav.len(), 44 + samples * 2);
        let peak = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| i16::from_le_bytes(*p).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 5_000, "tone should be audible, peak was {peak}");
        // The first and last samples fade from and to silence.
        assert_eq!(&wav[44..46], &[0, 0]);
        assert_eq!(&wav[wav.len() - 2..], &[0, 0]);
        let pcm = pcm_samples(&wav);
        assert_eq!(pcm.len(), samples);
        let peak_f = pcm.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak_f > 0.15 && peak_f < 0.4, "unexpected PCM peak {peak_f}");
    }

    #[test]
    fn mute_and_unmute_are_different_tones() {
        let mute = build_wav(350.0, TONE_MS);
        let unmute = build_wav(500.0, TONE_MS);
        assert_eq!(sample_count(&mute), sample_count(&unmute));
        assert_eq!(sample_count(&mute), (SAMPLE_RATE as usize * TONE_MS as usize) / 1000);
        assert_ne!(mute, unmute);
        // Stereo/mono and sample rate fields are set for mono 48 kHz 16-bit.
        assert_eq!(u16::from_le_bytes([mute[22], mute[23]]), 1);
        assert_eq!(u32::from_le_bytes([mute[24], mute[25], mute[26], mute[27]]), SAMPLE_RATE);
        assert_eq!(u16::from_le_bytes([mute[34], mute[35]]), 16);
        // Even length lets the WAV be viewed as 16-bit words for PlaySoundW.
        assert_eq!(wav_words(&mute).len() * 2, mute.len());
    }

    #[test]
    fn feedback_frequencies_match_the_web_client() {
        assert_eq!(feedback_frequency(false, FeedbackKind::Microphone, true), None);
        assert_eq!(feedback_frequency(false, FeedbackKind::Sound, false), None);
        assert_eq!(
            feedback_frequency(true, FeedbackKind::Microphone, true),
            Some(350.0)
        );
        assert_eq!(
            feedback_frequency(true, FeedbackKind::Microphone, false),
            Some(500.0)
        );
        assert_eq!(
            feedback_frequency(true, FeedbackKind::Sound, true),
            Some(450.0)
        );
        assert_eq!(
            feedback_frequency(true, FeedbackKind::Sound, false),
            Some(650.0)
        );
    }
}
