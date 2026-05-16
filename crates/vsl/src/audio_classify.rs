//! Audio classification via AST (Audio Spectrogram Transformer,
//! `MIT/ast-finetuned-audioset-10-10-0.4593`, exported to ONNX,
//! ~331 MB). Outputs 527 AudioSet class scores per ~10s window.
//!
//! Input pipeline matches HuggingFace's ASTFeatureExtractor:
//!   - 16 kHz mono float32
//!   - 25 ms window (400 samples), 10 ms hop (160 samples)
//!   - 128-bin HTK mel filterbank, 0-8000 Hz
//!   - log mel (with offset)
//!   - normalize: (x + 4.2677393) / 4.5689974   (per preprocessor_config.json)
//!   - shape [1, 1024, 128] (pad / truncate)
//!
//! Output: top-K AudioSet labels per clip (e.g. "Music", "Speech",
//! "Applause", "Vehicle", "Wind"), each with sigmoid probability.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::Array3;
use ort::session::Session;
use ort::value::Tensor;
use realfft::RealFftPlanner;
use serde::Serialize;

use crate::inference::{open_session_cpu, ort_anyhow};

const SAMPLE_RATE: usize = 16_000;
const FRAME_LEN:   usize = 400;     // 25 ms
const FRAME_STEP:  usize = 160;     // 10 ms
const FFT_SIZE:    usize = 512;     // next power of 2 ≥ FRAME_LEN
const NUM_MEL:     usize = 128;
const MAX_FRAMES:  usize = 1024;    // ~10.24 s window
const MEL_F_MIN:   f32 = 0.0;
const MEL_F_MAX:   f32 = 8000.0;

const MEAN: f32 = -4.2677393;
const STD:  f32 =  4.5689974;
const TOP_K: usize = 8;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioClipLabels {
    /// Number of 10.24 s windows analysed.
    pub windows:   u32,
    /// Top-K labels aggregated across all windows (max prob per label).
    pub labels:    Vec<AudioLabel>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioLabel {
    pub label:       String,
    /// Maximum sigmoid probability seen for this label across windows.
    pub probability: f32,
}

pub struct AudioClassifyPipeline {
    session: Mutex<Session>,
    labels:  Vec<String>,
    mel_fb:  Vec<Vec<f32>>,         // [NUM_MEL][FFT_SIZE/2+1]
}

impl AudioClassifyPipeline {
    pub async fn load(models_dir: &Path) -> Result<Self> {
        let dir = models_dir.join("audio").join("ast");
        let onnx = dir.join("model.onnx");
        let labels_file = dir.join("audioset_labels.txt");
        if !onnx.exists() {
            return Err(anyhow!("AST model missing: {} \
                (run optimum-cli export onnx --model MIT/ast-finetuned-audioset-10-10-0.4593)",
                onnx.display()));
        }
        if !labels_file.exists() {
            return Err(anyhow!("AudioSet labels missing: {}", labels_file.display()));
        }
        // CoreML EP hangs for ~minutes on first compilation of this
        // 331 MB AST graph (observed: process froze with 0% CPU after
        // OCR loaded). CPU works fine — AST is rare-cadence (per clip,
        // not per frame), so CPU is the right call here.
        let session = open_session_cpu(&onnx)
            .with_context(|| format!("opening {}", onnx.display()))?;
        let labels: Vec<String> = std::fs::read_to_string(&labels_file)?
            .lines()
            .map(|s| s.to_string())
            .collect();
        if labels.len() != 527 {
            return Err(anyhow!("expected 527 labels, got {}", labels.len()));
        }
        let mel_fb = build_htk_mel_filterbank(NUM_MEL, FFT_SIZE, SAMPLE_RATE, MEL_F_MIN, MEL_F_MAX);
        Ok(Self { session: Mutex::new(session), labels, mel_fb })
    }

    /// Classify a full clip's audio. Walks the audio in 10.24 s windows
    /// (the AST input length) and returns the top-K labels by max
    /// probability across windows.
    pub fn classify_video(&self, video_path: &str) -> Result<AudioClipLabels> {
        let samples = crate::audio_signals::decode_to_16k_mono_f32_pub(video_path)?;
        if samples.is_empty() {
            return Ok(AudioClipLabels { windows: 0, labels: Vec::new() });
        }
        // Build all 10ms-hop log-mel frames first; then chunk into
        // 1024-frame windows. AST was trained on 10.24 s clips, so
        // longer audio is processed as multiple non-overlapping windows.
        let logmel = self.compute_logmel(&samples);
        let n_frames = logmel.len() / NUM_MEL;
        if n_frames == 0 {
            return Ok(AudioClipLabels { windows: 0, labels: Vec::new() });
        }
        let n_windows = ((n_frames + MAX_FRAMES - 1) / MAX_FRAMES).max(1);

        // Track max probability per label across windows.
        let mut max_probs = vec![0.0f32; self.labels.len()];

        for w in 0..n_windows {
            let start = w * MAX_FRAMES;
            let end   = (start + MAX_FRAMES).min(n_frames);
            // Pad/truncate to MAX_FRAMES.
            let mut window = vec![0.0f32; MAX_FRAMES * NUM_MEL];
            for f in 0..(end - start) {
                let src = (start + f) * NUM_MEL;
                let dst = f * NUM_MEL;
                window[dst..dst + NUM_MEL]
                    .copy_from_slice(&logmel[src..src + NUM_MEL]);
            }
            // Normalize.
            for x in window.iter_mut() { *x = (*x - MEAN) / STD; }

            let arr = Array3::from_shape_vec((1, MAX_FRAMES, NUM_MEL), window)?;
            let input = Tensor::from_array(arr).map_err(ort_anyhow)?;

            let mut sess = self.session.lock().unwrap();
            let outs = sess.run(ort::inputs!["input_values" => input]).map_err(ort_anyhow)?;
            let v = outs.iter().next()
                .ok_or_else(|| anyhow!("AST returned no outputs"))?
                .1;
            let (shape, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
            let dims = shape.as_ref();
            if dims.len() != 2 || dims[0] != 1 || dims[1] as usize != self.labels.len() {
                return Err(anyhow!("unexpected AST output shape {:?}", dims));
            }
            for (i, &logit) in data.iter().enumerate() {
                let p = sigmoid(logit);
                if p > max_probs[i] { max_probs[i] = p; }
            }
        }

        // Top-K by probability.
        let mut indexed: Vec<(usize, f32)> = max_probs.iter().enumerate()
            .map(|(i, &p)| (i, p)).collect();
        indexed.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let top: Vec<AudioLabel> = indexed.into_iter()
            .take(TOP_K)
            .filter(|(_, p)| *p > 0.05)            // drop noise floor
            .map(|(i, p)| AudioLabel { label: self.labels[i].clone(), probability: p })
            .collect();

        Ok(AudioClipLabels { windows: n_windows as u32, labels: top })
    }

    /// Compute log-mel spectrogram for a full audio buffer, returning
    /// a flat row-major buffer of shape [n_frames, NUM_MEL].
    fn compute_logmel(&self, samples: &[f32]) -> Vec<f32> {
        let n_frames = if samples.len() < FRAME_LEN { 0 }
                       else { 1 + (samples.len() - FRAME_LEN) / FRAME_STEP };
        if n_frames == 0 { return Vec::new(); }

        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let mut buf_in  = fft.make_input_vec();
        let mut buf_out = fft.make_output_vec();

        let window = hann_window(FRAME_LEN);
        let n_bins = FFT_SIZE / 2 + 1;
        let mut out = vec![0.0f32; n_frames * NUM_MEL];

        for f in 0..n_frames {
            let start = f * FRAME_STEP;
            // Zero-pad frame to FFT_SIZE; apply Hann window over FRAME_LEN.
            for i in 0..FFT_SIZE {
                buf_in[i] = if i < FRAME_LEN {
                    samples.get(start + i).copied().unwrap_or(0.0) * window[i]
                } else { 0.0 };
            }
            fft.process(&mut buf_in, &mut buf_out).expect("fft");
            // Power spectrum.
            let mut power = vec![0.0f32; n_bins];
            for i in 0..n_bins {
                let c = buf_out[i];
                power[i] = c.re * c.re + c.im * c.im;
            }
            // Apply mel filterbank → log.
            for m in 0..NUM_MEL {
                let mut sum = 0.0f32;
                let fb_row = &self.mel_fb[m];
                for i in 0..n_bins { sum += power[i] * fb_row[i]; }
                // log(mel + epsilon). HF AST uses log(x + 1e-10) + scale,
                // but the normalization (mean/std) absorbs offsets — only
                // the ratio matters.
                out[f * NUM_MEL + m] = (sum + 1e-10).ln();
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn build_htk_mel_filterbank(
    num_mel:    usize,
    fft_size:   usize,
    sample_rate: usize,
    f_min:      f32,
    f_max:      f32,
) -> Vec<Vec<f32>> {
    // HTK mel formula: m = 2595 * log10(1 + f/700)
    let n_bins = fft_size / 2 + 1;
    let mel_lo = hz_to_htk_mel(f_min);
    let mel_hi = hz_to_htk_mel(f_max);
    // num_mel + 2 mel-spaced points define num_mel triangular filters.
    let mut mel_pts = Vec::with_capacity(num_mel + 2);
    for i in 0..num_mel + 2 {
        let m = mel_lo + (mel_hi - mel_lo) * (i as f32) / (num_mel + 1) as f32;
        mel_pts.push(htk_mel_to_hz(m));
    }
    // Convert to FFT-bin indices (fractional).
    let bin_pts: Vec<f32> = mel_pts.iter()
        .map(|&hz| hz * fft_size as f32 / sample_rate as f32)
        .collect();
    let mut fb = vec![vec![0.0f32; n_bins]; num_mel];
    for m in 0..num_mel {
        let lo = bin_pts[m];
        let mid = bin_pts[m + 1];
        let hi = bin_pts[m + 2];
        for k in 0..n_bins {
            let kf = k as f32;
            let v = if kf < lo || kf > hi {
                0.0
            } else if kf <= mid {
                (kf - lo) / (mid - lo).max(1e-8)
            } else {
                (hi - kf) / (hi - mid).max(1e-8)
            };
            fb[m][k] = v;
        }
    }
    fb
}

fn hz_to_htk_mel(hz: f32) -> f32 { 2595.0 * (1.0 + hz / 700.0).log10() }
fn htk_mel_to_hz(m: f32) -> f32 { 700.0 * (10f32.powf(m / 2595.0) - 1.0) }

fn hann_window(n: usize) -> Vec<f32> {
    let mut w = Vec::with_capacity(n);
    let denom = (n - 1) as f32;
    for i in 0..n {
        let x = i as f32 / denom;
        w.push(0.5 * (1.0 - (2.0 * std::f32::consts::PI * x).cos()));
    }
    w
}

fn sigmoid(x: f32) -> f32 {
    if x >= 0.0 { 1.0 / (1.0 + (-x).exp()) }
    else { let z = x.exp(); z / (1.0 + z) }
}
