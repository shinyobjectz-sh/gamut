//! Monocular relative-depth estimation via DepthAnythingV2-small (~94 MB ONNX).
//!
//! What the planner gets:
//!   - 16×16 normalized depth grid per sampled frame (256 floats stored
//!     row-major, [0..1] where 1 = closest object in the frame).
//!
//! What this unlocks:
//!   - "Closer subject" tie-breaking when two faces have similar
//!     confidence — the planner picks the foreground one.
//!   - True foreground vs. background separation for B-roll fallback,
//!     complementing the focus_map (focus is texture-confused; depth
//!     isn't).
//!   - Future: per-object depth z-rank stored on DetectedObject.
//!
//! Per-frame flow:
//!   1. Sample every 500 ms (sparser than DINO — depth changes slowly,
//!      and the model is the heaviest specialist).
//!   2. Resize to 518×518 (37×14, which the model wants), ImageNet-
//!      normalize, run inference.
//!   3. Output is a 518×518 relative-depth map. Min-max normalize per
//!      frame, then downsample to 16×16 by averaging cells.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::Array4;
use ort::session::Session;
use ort::value::Tensor;

use crate::inference::{open_session, ort_anyhow};
use crate::types::FrameIndex;

// 14 × 14 = 196 — patch-aligned, ~3.5× fewer pixels than 364 (so
// ~3-4× faster on CoreML). Output is mean-pooled to 16×16 regardless,
// so any input above ~225 is oversampled for our use case anyway.
// Combined with fp16 weights below, full DAv2-Small ViT runs in ~110-
// 140 ms/frame on Apple Silicon, down from ~554 ms at 364×fp32.
const MODEL_SIZE: usize = 196;
const GRID:       usize = 16;          // stored grid resolution

const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD:  [f32; 3] = [0.229, 0.224, 0.225];

pub struct DepthPipeline {
    session: Mutex<Session>,
}

impl DepthPipeline {
    pub async fn load(models_dir: &Path) -> Result<Self> {
        // Prefer the fp16-quantized weights when present — ~2× faster
        // on Apple Silicon and identical output on this kind of
        // ViT-S/14 backbone. Fall back to fp32 if the user hasn't run
        // tools/quantize_depth_fp16.py yet. DEPTH_DISABLE_FP16=1 forces
        // the fp32 path for A/B regression checks.
        let dir = models_dir.join("depth");
        let fp16 = dir.join("depth_anything_v2_small_fp16.onnx");
        let fp32 = dir.join("depth_anything_v2_small.onnx");
        let allow_fp16 = std::env::var("DEPTH_DISABLE_FP16").as_deref() != Ok("1");
        let onnx = if allow_fp16 && fp16.exists() {
            tracing::info!("depth using fp16 weights");
            fp16
        } else {
            fp32
        };
        if !onnx.exists() {
            return Err(anyhow!("depth model missing: {} \
                (run tools/fetch_depth_onnx.py)", onnx.display()));
        }
        let session = open_session(&onnx)
            .with_context(|| format!("opening {}", onnx.display()))?;
        Ok(Self { session: Mutex::new(session) })
    }

    /// Run depth on one RGB frame; return GRID×GRID normalized depth
    /// in row-major order, values in [0..1] (1 = closest).
    pub fn process_frame(&self, rgb: &[u8], src_w: u32, src_h: u32) -> Result<Vec<f32>> {
        let img = image::RgbImage::from_raw(src_w, src_h, rgb.to_vec())
            .ok_or_else(|| anyhow!("frame buffer is not a valid RGB image"))?;
        let resized = image::imageops::resize(
            &img, MODEL_SIZE as u32, MODEL_SIZE as u32, image::imageops::FilterType::Triangle,
        );

        let mut nchw = Array4::<f32>::zeros((1, 3, MODEL_SIZE, MODEL_SIZE));
        for y in 0..MODEL_SIZE {
            for x in 0..MODEL_SIZE {
                let p = resized.get_pixel(x as u32, y as u32);
                for c in 0..3 {
                    let v = p[c] as f32 / 255.0;
                    nchw[(0, c, y, x)] = (v - IMAGENET_MEAN[c]) / IMAGENET_STD[c];
                }
            }
        }

        let input = Tensor::from_array(nchw).map_err(ort_anyhow)?;
        let mut sess = self.session.lock().unwrap();
        let outs = sess.run(ort::inputs!["pixel_values" => input]).map_err(ort_anyhow)?;
        let v = outs.iter().next()
            .ok_or_else(|| anyhow!("depth returned no outputs"))?
            .1;
        let (shape, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims = shape.as_ref();
        // Expected [1, H, W] (squeezed channel) — H, W are multiples of 14.
        if dims.len() != 3 || dims[0] != 1 {
            return Err(anyhow!("unexpected depth output shape {:?}", dims));
        }
        let h = dims[1] as usize;
        let w = dims[2] as usize;

        // Min-max normalize the full map so values land in [0, 1].
        // The model outputs *relative* depth; absolute scale is
        // meaningless across clips, so per-frame normalization is what
        // a downstream consumer actually wants.
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for &v in data.iter() {
            if v < min { min = v; }
            if v > max { max = v; }
        }
        let range = (max - min).max(1e-6);

        // Downsample to GRID×GRID by mean-pooling. We don't need the
        // full 518² map — 16² is enough for foreground/background
        // disambiguation and keeps storage at ~1 KB/frame.
        let mut grid = vec![0.0f32; GRID * GRID];
        let mut counts = vec![0u32; GRID * GRID];
        for y in 0..h {
            let gy = (y * GRID) / h;
            for x in 0..w {
                let gx = (x * GRID) / w;
                let v = (data[y * w + x] - min) / range;
                grid[gy * GRID + gx] += v;
                counts[gy * GRID + gx] += 1;
            }
        }
        for i in 0..grid.len() {
            if counts[i] > 0 { grid[i] /= counts[i] as f32; }
        }
        Ok(grid)
    }
}

// ---------------------------------------------------------------------------
// Public entry — same shape as run_pose_native / run_face_rec_native.
// ---------------------------------------------------------------------------

pub fn run_depth_native(
    pipeline:   &DepthPipeline,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut sampled = 0u32;
    let mut filled  = 0u32;
    while let Some(s) = sampler.next_frame()? {
        sampled += 1;
        let grid = match pipeline.process_frame(&s.rgb, s.native_w, s.native_h) {
            Ok(g) => g,
            Err(e) => { tracing::warn!("depth frame {} failed: {e:#}", s.timestamp_ms); continue; }
        };
        if let Some(idx) = nearest_frame_idx(frames, s.timestamp_ms) {
            frames[idx].depth_grid = Some(grid);
            filled += 1;
        }
    }
    tracing::info!("depth · {sampled} frames sampled · {filled} grids filled (16×16)");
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
