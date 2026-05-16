//! Cheap audio descriptors — pure Rust, no model.
//!
//! Per-window (50 ms hop, 1024-sample STFT at 16 kHz):
//!   - rms              loudness (peak detection, excitement curve)
//!   - zcr              zero-crossing rate (speech ~0.1, music varies, silence ~0)
//!   - spectral_centroid    "brightness" (treble-heavy music vs voice)
//!   - spectral_flux        rate of spectral change (speech > silence;
//!                          music depends on production density)
//!   - onset_strength       composite peak detector — beats / impacts
//!
//! Per-clip:
//!   - tempo_bpm                if onsets are periodic; 0 = no detected tempo
//!   - silence_ms_total         sum of windows below silence_rms threshold
//!   - speech_ms / music_ms / silence_ms — coarse 3-way classification
//!
//! These signals together drive:
//!   - "edit on the beat" (planner snaps cuts to onset spikes)
//!   - excitement-curve-driven crop tightness (calm = wide, peak = tight)
//!   - music-only vs speech segments without a classification model.

use std::sync::Arc;

use anyhow::{anyhow, Result};
use realfft::RealFftPlanner;

const SAMPLE_RATE: usize = 16_000;
const FFT_SIZE:    usize = 1024;
const HOP_SIZE:    usize = 800;            // 50 ms hop @ 16 kHz
const NUM_BINS:    usize = FFT_SIZE / 2 + 1;

const SILENCE_RMS:    f32 = 0.005;         // -46 dBFS, near-quiet
const SPEECH_ZCR_LO:  f32 = 0.04;
const SPEECH_ZCR_HI:  f32 = 0.20;
const MUSIC_FLUX_THR: f32 = 0.10;          // rough — depends on genre

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSignals {
    /// Hop in milliseconds — caller multiplies index by this to get
    /// timestamps. Stored so consumers know the cadence without a
    /// secondary lookup.
    pub hop_ms:           u32,

    pub rms:               Vec<f32>,
    pub zcr:               Vec<f32>,
    pub spectral_centroid: Vec<f32>,        // Hz
    pub spectral_flux:     Vec<f32>,
    pub onset_strength:    Vec<f32>,

    /// Estimated tempo in BPM, 0 if no clear periodicity detected.
    pub tempo_bpm:         f32,

    pub speech_ms:         u32,
    pub music_ms:          u32,
    pub silence_ms:        u32,
}

/// Read 16 kHz mono f32 samples from a video file via ffmpeg, then
/// compute the descriptors in-process. ffmpeg is shelled out — same
/// pattern as the existing audio runner.
pub fn compute_for_video(video_path: &str) -> Result<AudioSignals> {
    let samples = decode_to_16k_mono_f32(video_path)?;
    Ok(compute(&samples))
}

pub fn compute(samples: &[f32]) -> AudioSignals {
    let n_windows = if samples.len() <= FFT_SIZE { 1 }
                    else { 1 + (samples.len() - FFT_SIZE) / HOP_SIZE };

    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);
    let window = hann_window(FFT_SIZE);
    let mut buf_in = fft.make_input_vec();
    let mut buf_out = fft.make_output_vec();

    let mut rms_v   = Vec::with_capacity(n_windows);
    let mut zcr_v   = Vec::with_capacity(n_windows);
    let mut sc_v    = Vec::with_capacity(n_windows);
    let mut flux_v  = Vec::with_capacity(n_windows);
    let mut prev_mag: Vec<f32> = vec![0.0; NUM_BINS];

    for w in 0..n_windows {
        let start = w * HOP_SIZE;
        let frame = window_at(samples, start, FFT_SIZE);

        // RMS
        let energy: f32 = frame.iter().map(|x| x * x).sum::<f32>() / FFT_SIZE as f32;
        rms_v.push(energy.sqrt());

        // ZCR
        let mut crossings = 0u32;
        for i in 1..frame.len() {
            if (frame[i] >= 0.0) != (frame[i - 1] >= 0.0) { crossings += 1; }
        }
        zcr_v.push(crossings as f32 / frame.len() as f32);

        // FFT (windowed)
        for i in 0..FFT_SIZE {
            buf_in[i] = frame[i] * window[i];
        }
        fft.process(&mut buf_in, &mut buf_out).expect("fft");

        let mut mag = vec![0.0f32; NUM_BINS];
        for i in 0..NUM_BINS {
            let c = buf_out[i];
            mag[i] = (c.re * c.re + c.im * c.im).sqrt();
        }

        // Spectral centroid (Hz)
        let mut num = 0.0f32;
        let mut den = 0.0f32;
        for i in 0..NUM_BINS {
            let f_hz = i as f32 * SAMPLE_RATE as f32 / FFT_SIZE as f32;
            num += f_hz * mag[i];
            den += mag[i];
        }
        sc_v.push(if den > 1e-8 { num / den } else { 0.0 });

        // Spectral flux — sum of positive bin-wise differences.
        let mut flux = 0.0f32;
        for i in 0..NUM_BINS {
            let d = mag[i] - prev_mag[i];
            if d > 0.0 { flux += d; }
        }
        flux_v.push(flux / NUM_BINS as f32);
        prev_mag = mag;
    }

    // Onset strength = high-pass-filtered spectral flux peak track.
    let onsets = onset_strength_from_flux(&flux_v);

    // Tempo from onset autocorrelation, restricted to 60..180 BPM.
    let tempo = estimate_tempo_bpm(&onsets);

    // Coarse 3-way classification per window.
    let mut speech_ms = 0u32;
    let mut music_ms = 0u32;
    let mut silence_ms = 0u32;
    let hop_ms = (HOP_SIZE as f32 * 1000.0 / SAMPLE_RATE as f32) as u32;
    for i in 0..n_windows {
        if rms_v[i] < SILENCE_RMS {
            silence_ms += hop_ms;
        } else if zcr_v[i] >= SPEECH_ZCR_LO && zcr_v[i] <= SPEECH_ZCR_HI
                  && flux_v[i] < MUSIC_FLUX_THR {
            speech_ms += hop_ms;
        } else {
            music_ms += hop_ms;
        }
    }

    AudioSignals {
        hop_ms,
        rms:               rms_v,
        zcr:               zcr_v,
        spectral_centroid: sc_v,
        spectral_flux:     flux_v,
        onset_strength:    onsets,
        tempo_bpm:         tempo,
        speech_ms,
        music_ms,
        silence_ms,
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn hann_window(n: usize) -> Arc<Vec<f32>> {
    let mut w = Vec::with_capacity(n);
    let denom = (n - 1) as f32;
    for i in 0..n {
        let x = i as f32 / denom;
        w.push(0.5 * (1.0 - (2.0 * std::f32::consts::PI * x).cos()));
    }
    Arc::new(w)
}

fn window_at(samples: &[f32], start: usize, len: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    let take = len.min(samples.len().saturating_sub(start));
    out[..take].copy_from_slice(&samples[start..start + take]);
    out
}

/// Onset strength: half-wave-rectified flux smoothed against its
/// short-window mean (poor man's adaptive threshold). Captures sudden
/// energy increases — beats, impacts, applause.
fn onset_strength_from_flux(flux: &[f32]) -> Vec<f32> {
    let n = flux.len();
    let win = 8;
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let lo = i.saturating_sub(win);
        let hi = (i + win).min(n);
        let mut sum = 0.0;
        for j in lo..hi { sum += flux[j]; }
        let mean = sum / (hi - lo) as f32;
        out[i] = (flux[i] - mean).max(0.0);
    }
    out
}

fn estimate_tempo_bpm(onsets: &[f32]) -> f32 {
    let n = onsets.len();
    if n < 60 { return 0.0; }

    // Autocorrelate over lags corresponding to 60..180 BPM at 50 ms hop.
    // 60 BPM = 1 onset/sec = 20 hops; 180 BPM = 3/sec = ~7 hops.
    let lag_min = 7;
    let lag_max = 20;

    let mean: f32 = onsets.iter().sum::<f32>() / n as f32;
    let centered: Vec<f32> = onsets.iter().map(|x| x - mean).collect();

    let mut best_lag = 0usize;
    let mut best_score = 0.0f32;
    for lag in lag_min..=lag_max {
        let mut s = 0.0f32;
        for i in 0..(n - lag) {
            s += centered[i] * centered[i + lag];
        }
        if s > best_score {
            best_score = s;
            best_lag = lag;
        }
    }
    if best_lag == 0 || best_score <= 0.0 { return 0.0; }
    // BPM = 60 / (lag_in_seconds); lag_in_seconds = lag * hop_ms / 1000.
    let hop_s = HOP_SIZE as f32 / SAMPLE_RATE as f32;
    60.0 / (best_lag as f32 * hop_s)
}

/// Public alias — audio_classify reuses the same decode.
pub fn decode_to_16k_mono_f32_pub(video_path: &str) -> Result<Vec<f32>> {
    decode_to_16k_mono_f32(video_path)
}

/// Shell out to ffmpeg for 16 kHz mono f32le samples. Same pattern
/// the rest of the worker uses for video decoding.
fn decode_to_16k_mono_f32(video_path: &str) -> Result<Vec<f32>> {
    use std::process::{Command, Stdio};
    let out = Command::new("ffmpeg")
        .args([
            "-loglevel", "error",
            "-i", video_path,
            "-vn",
            "-ac", "1",
            "-ar", &SAMPLE_RATE.to_string(),
            "-f", "f32le",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| anyhow!("ffmpeg spawn failed: {e}"))?;
    if !out.status.success() {
        return Err(anyhow!("ffmpeg audio decode failed: {}",
            String::from_utf8_lossy(&out.stderr)));
    }
    let bytes = out.stdout;
    let n = bytes.len() / 4;
    let mut samples = Vec::with_capacity(n);
    for i in 0..n {
        samples.push(f32::from_le_bytes([
            bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2], bytes[i * 4 + 3],
        ]));
    }
    Ok(samples)
}
