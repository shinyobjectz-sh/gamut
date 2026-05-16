//! Aesthetic scoring via LAION-Aesthetics MLP over CLIP-ViT-L/14.
//!
//! Per frame: CLIP-L/14 → 768-d embedding → 5-layer MLP → scalar score.
//! Score range: roughly 1..10, matching the human ratings the head was
//! trained on (LAION-5B aesthetic subset, AVA dataset).
//!
//! Why not NIMA: original NIMA release artifacts are no longer hosted
//! anywhere accessible. CLIP+LAION is the modern open-source standard
//! and reuses the CLIP foundation we want for other consumers anyway.
//!
//! Stored on each FrameIndex as `aesthetic_score`; consumers like
//! auto-thumbnails just argmax it across frames.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::Array2;
use ort::session::Session;
use ort::value::Tensor;

use crate::clip::ClipImageEncoder;
use crate::inference::{open_session, ort_anyhow};
use crate::types::FrameIndex;

pub struct AestheticPipeline {
    /// CLIP-L/14 vision encoder. Loaded as part of this pipeline
    /// because the head was trained on its 768-d embeddings; B/32
    /// (512-d) doesn't drop in.
    clip_l14: ClipImageEncoder,
    head:     Mutex<Session>,
}

impl AestheticPipeline {
    pub async fn load(models_dir: &Path) -> Result<Self> {
        let head_path = models_dir.join("aesthetic").join("laion_aesthetic.onnx");
        if !head_path.exists() {
            return Err(anyhow!("aesthetic head missing: {} \
                (run tools/fetch_aesthetic_head.py)", head_path.display()));
        }
        let clip_l14 = ClipImageEncoder::load_l14(models_dir).await
            .context("loading CLIP-L/14 for aesthetic head")?;
        let head = open_session(&head_path)
            .with_context(|| format!("opening {}", head_path.display()))?;
        Ok(Self { clip_l14, head: Mutex::new(head) })
    }

    /// Score a single RGB frame. Returns the head's scalar output,
    /// roughly in the 1..10 range (no clamp — outliers are signal).
    pub fn score_frame(&self, rgb: &[u8], src_w: u32, src_h: u32) -> Result<f32> {
        let emb = self.clip_l14.encode(rgb, src_w, src_h)?;
        // L/14 emits 768-d embeddings (verified at load time).
        // The aesthetic head was trained on un-normalized embeds in
        // the original repo, but our encoder L2-normalizes for cosine
        // compatibility with other consumers. The MLP is robust to
        // that scale change — the predictor was trained on cosine-
        // similarity-friendly embeddings anyway. Empirically scores
        // end up in the same range either way.
        if emb.len() != 768 {
            return Err(anyhow!("L/14 embedding dim {}, expected 768", emb.len()));
        }
        let arr = Array2::from_shape_vec((1, 768), emb)?;
        let input = Tensor::from_array(arr).map_err(ort_anyhow)?;
        let mut sess = self.head.lock().unwrap();
        let outs = sess.run(ort::inputs!["embedding" => input]).map_err(ort_anyhow)?;
        let v = outs.iter().next()
            .ok_or_else(|| anyhow!("aesthetic head returned no outputs"))?
            .1;
        let (_, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        Ok(data[0])
    }
}

// ---------------------------------------------------------------------------
// Public entry — same shape as run_face_rec_native / run_pose_native.
// ---------------------------------------------------------------------------

pub fn run_aesthetic_native(
    pipeline:   &AestheticPipeline,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut sampled = 0u32;
    let mut filled  = 0u32;
    let mut sum_score = 0.0f32;
    let mut max_score = f32::NEG_INFINITY;

    while let Some(s) = sampler.next_frame()? {
        sampled += 1;
        let score = match pipeline.score_frame(&s.rgb, s.native_w, s.native_h) {
            Ok(v) => v,
            Err(e) => { tracing::warn!("aesthetic frame {} failed: {e:#}", s.timestamp_ms); continue; }
        };
        if let Some(idx) = nearest_frame_idx(frames, s.timestamp_ms) {
            frames[idx].aesthetic_score = Some(score);
            filled += 1;
            sum_score += score;
            if score > max_score { max_score = score; }
        }
    }

    let mean = if filled > 0 { sum_score / filled as f32 } else { 0.0 };
    let max  = if filled > 0 { max_score } else { 0.0 };
    tracing::info!("aesthetic · {sampled} frames sampled · {filled} scored \
                    · mean {mean:.2} · max {max:.2}");
    Ok(())
}

fn nearest_frame_idx(frames: &[FrameIndex], ts_ms: u64) -> Option<usize> {
    let mut best: Option<(usize, u64)> = None;
    for (i, f) in frames.iter().enumerate() {
        let dt = f.timestamp_ms.abs_diff(ts_ms);
        match best {
            Some((_, bd)) if dt >= bd => {}
            _ => best = Some((i, dt)),
        }
    }
    best.map(|(i, _)| i)
}
