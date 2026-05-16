//! CLIP image encoder via ort. The foundation model for several
//! consumers of the index:
//!   - aesthetic scoring (LAION-Aesthetics MLP head over L/14 embeds)
//!   - auto-thumbnails (rank frames by aesthetic + saliency)
//!   - B-roll matching (cosine similarity in CLIP space)
//!   - zero-shot search (text encoder, future work)
//!
//! Two backbones are loaded:
//!
//!   ViT-B/32 (335 MB)   → 512-d embeds, used by everything that
//!                         doesn't need aesthetic accuracy.
//!   ViT-L/14 (1.1 GB)   → 768-d embeds, used only by aesthetic
//!                         scoring because that's what the
//!                         LAION-Aesthetics head was trained on.
//!
//! Why two encoders: re-training a B/32-sized aesthetic head is half
//! a day of work — saved as a future optimization. For ship-it the
//! 1 GB hit is worth not having to retrain.
//!
//! Both encoders use the same ImageNet-style preprocessing — bilinear
//! resize to the model input, center crop, normalize with CLIP's
//! mean/std. Stored at 512-d (B/32) or 768-d (L/14) per frame.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::Array4;
use ort::session::Session;
use ort::value::Tensor;

use crate::inference::{open_session, ort_anyhow};
use ndarray::Array2;

const CLIP_MEAN: [f32; 3] = [0.48145466, 0.4578275,  0.40821073];
const CLIP_STD:  [f32; 3] = [0.26862954, 0.26130258, 0.27577711];

#[derive(Debug, Clone, Copy)]
pub enum ClipBackbone {
    /// ViT-B/32, 224×224 input, 512-d embedding. General-purpose.
    BasePatch32,
    /// ViT-L/14, 224×224 input, 768-d embedding. Used by aesthetic
    /// head — has to match the dim the head was trained on.
    LargePatch14,
}

impl ClipBackbone {
    pub fn input_size(self) -> usize { 224 }
    pub fn embed_dim(self)  -> usize {
        match self { Self::BasePatch32 => 512, Self::LargePatch14 => 768 }
    }
}

pub struct ClipImageEncoder {
    session:  Mutex<Session>,
    backbone: ClipBackbone,
}

impl ClipImageEncoder {
    pub async fn load_b32(models_dir: &Path) -> Result<Self> {
        let onnx = models_dir.join("clip").join("clip_vision.onnx");
        if !onnx.exists() {
            return Err(anyhow!("CLIP-B/32 missing: {} (run tools/fetch_clip_onnx.py)",
                onnx.display()));
        }
        let session = open_session(&onnx)
            .with_context(|| format!("opening {}", onnx.display()))?;
        Ok(Self { session: Mutex::new(session), backbone: ClipBackbone::BasePatch32 })
    }

    pub async fn load_l14(models_dir: &Path) -> Result<Self> {
        let onnx = models_dir.join("aesthetic").join("clip_l14_vision.onnx");
        if !onnx.exists() {
            return Err(anyhow!("CLIP-L/14 missing: {} (run tools/fetch_aesthetic_head.py)",
                onnx.display()));
        }
        let session = open_session(&onnx)
            .with_context(|| format!("opening {}", onnx.display()))?;
        Ok(Self { session: Mutex::new(session), backbone: ClipBackbone::LargePatch14 })
    }

    pub fn backbone(&self) -> ClipBackbone { self.backbone }

    /// Encode one RGB frame. Returns the L2-normalized embedding so
    /// downstream cosine-similarity is just a dot product.
    pub fn encode(&self, rgb: &[u8], src_w: u32, src_h: u32) -> Result<Vec<f32>> {
        let size = self.backbone.input_size();
        let nchw = preprocess(rgb, src_w, src_h, size)?;
        let input = Tensor::from_array(nchw).map_err(ort_anyhow)?;
        let mut sess = self.session.lock().unwrap();
        let outs = sess.run(ort::inputs!["pixel_values" => input]).map_err(ort_anyhow)?;
        let v = outs.iter().next()
            .ok_or_else(|| anyhow!("clip returned no outputs"))?
            .1;
        let (shape, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims = shape.as_ref();
        let dim = self.backbone.embed_dim() as i64;
        if dims.len() != 2 || dims[0] != 1 || dims[1] != dim {
            return Err(anyhow!("clip output shape {:?}, expected [1, {}]", dims, dim));
        }
        let mut emb = data.to_vec();
        l2_normalize(&mut emb);
        Ok(emb)
    }
}

fn preprocess(rgb: &[u8], src_w: u32, src_h: u32, size: usize) -> Result<Array4<f32>> {
    // CLIP preprocessor: bicubic resize so shortest edge = size, then
    // center-crop to size×size. We use Triangle (bilinear) here —
    // negligible quality difference at 224 px.
    let img = image::RgbImage::from_raw(src_w, src_h, rgb.to_vec())
        .ok_or_else(|| anyhow!("frame is not a valid RGB buffer"))?;
    let scale = size as f32 / src_w.min(src_h) as f32;
    let new_w = (src_w as f32 * scale).round() as u32;
    let new_h = (src_h as f32 * scale).round() as u32;
    let resized = image::imageops::resize(
        &img, new_w, new_h, image::imageops::FilterType::Triangle,
    );
    let crop_x = ((new_w as usize).saturating_sub(size)) / 2;
    let crop_y = ((new_h as usize).saturating_sub(size)) / 2;

    let mut nchw = Array4::<f32>::zeros((1, 3, size, size));
    for y in 0..size {
        for x in 0..size {
            let p = resized.get_pixel((crop_x + x) as u32, (crop_y + y) as u32);
            for c in 0..3 {
                let v = p[c] as f32 / 255.0;
                nchw[(0, c, y, x)] = (v - CLIP_MEAN[c]) / CLIP_STD[c];
            }
        }
    }
    Ok(nchw)
}

fn l2_normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
    for x in v.iter_mut() { *x /= n; }
}

// ---------------------------------------------------------------------------
// Public entry — same shape as the other specialist stages so the
// dispatch in server.rs is uniform.
// ---------------------------------------------------------------------------

pub fn run_clip_native(
    encoder:    &ClipImageEncoder,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [crate::types::FrameIndex],
) -> anyhow::Result<()> {
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut sampled = 0u32;
    let mut filled  = 0u32;
    while let Some(s) = sampler.next_frame()? {
        sampled += 1;
        let emb = match encoder.encode(&s.rgb, s.native_w, s.native_h) {
            Ok(e) => e,
            Err(e) => { tracing::warn!("clip frame {} failed: {e:#}", s.timestamp_ms); continue; }
        };
        if let Some(idx) = nearest_frame_idx(frames, s.timestamp_ms) {
            frames[idx].clip_embedding = Some(emb);
            filled += 1;
        }
    }
    tracing::info!("clip · {sampled} frames sampled · {filled} embeddings stored ({}-d)",
        encoder.backbone().embed_dim());
    Ok(())
}

fn nearest_frame_idx(frames: &[crate::types::FrameIndex], ts_ms: u64) -> Option<usize> {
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

// ---------------------------------------------------------------------------
// Text encoder — for zero-shot search. Output is L2-normalized 512-d
// embedding in the same space as ClipImageEncoder::BasePatch32, so a
// dot product directly gives cosine similarity for KNN queries.
// ---------------------------------------------------------------------------

pub struct ClipTextEncoder {
    session:   Mutex<Session>,
    tokenizer: tokenizers::Tokenizer,
}

impl ClipTextEncoder {
    pub async fn load(models_dir: &Path) -> anyhow::Result<Self> {
        let onnx = models_dir.join("clip").join("clip_text.onnx");
        let tok  = models_dir.join("clip").join("tokenizer.json");
        if !onnx.exists() {
            return Err(anyhow!("CLIP text encoder missing: {} (run tools/fetch_clip_onnx.py)",
                onnx.display()));
        }
        if !tok.exists() {
            return Err(anyhow!("CLIP tokenizer missing: {}", tok.display()));
        }
        let session = open_session(&onnx)
            .with_context(|| format!("opening {}", onnx.display()))?;
        let tokenizer = tokenizers::Tokenizer::from_file(&tok)
            .map_err(|e| anyhow!("loading tokenizer.json: {e}"))?;
        Ok(Self { session: Mutex::new(session), tokenizer })
    }

    /// Encode a text query. Returns a 512-d L2-normalized embedding
    /// in the same space as the B/32 image encoder output.
    pub fn encode(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        let enc = self.tokenizer.encode(text, true)
            .map_err(|e| anyhow!("tokenize: {e}"))?;
        let ids: Vec<i64> = enc.get_ids().iter().map(|&v| v as i64).collect();
        let arr = Array2::<i64>::from_shape_vec((1, ids.len()), ids)?;
        let input = Tensor::from_array(arr).map_err(ort_anyhow)?;

        let mut sess = self.session.lock().unwrap();
        let outs = sess.run(ort::inputs!["input_ids" => input]).map_err(ort_anyhow)?;
        let v = outs.iter().next()
            .ok_or_else(|| anyhow!("text encoder returned no outputs"))?
            .1;
        let (shape, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims = shape.as_ref();
        if dims.len() != 2 || dims[0] != 1 || dims[1] != 512 {
            return Err(anyhow!("text encoder shape {:?}, expected [1, 512]", dims));
        }
        let mut emb = data.to_vec();
        l2_normalize(&mut emb);
        Ok(emb)
    }
}
