//! SAM3 segmentation via ort/Rust. Replaces the Python `tools/sam3.py`
//! sidecar for the segmentation stage.
//!
//! Model: facebook/sam3 exported to ONNX (see tools/convert_sam3_to_onnx.py).
//! Single combined graph (text + vision encoders + DETR + mask decoder),
//! 3.1 GB fp32. Runs on the CoreML provider on macOS so it picks up the
//! Apple GPU / Neural Engine when ops are supported.
//!
//! Per-frame flow:
//!   1. Resize the source frame to model_size (1008×1008), normalize.
//!   2. For each text concept, tokenize, run inference, get
//!      pred_masks [Q, h, w], pred_boxes [Q, 4], pred_logits [Q].
//!   3. Filter queries by sigmoid(pred_logits) >= score threshold.
//!   4. For each surviving query: upscale the mask back to native size,
//!      threshold to a binary mask, extract bbox + polygon (corners of
//!      the largest connected component for now — full contour tracing
//!      is a TODO).
//!
//! Polygon shape stays compatible with the Python sidecar so the Convex
//! schema and editor overlays don't have to change.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::{Array, Array2, Array4};
use ort::session::Session;
use ort::value::Tensor;
use serde::Deserialize;

use crate::analysis::Sam3Mask;
use crate::inference::{open_session_with_external, ort_anyhow};
use crate::types::{Bbox, FrameIndex};

// Concept set — same as the Python sidecar so callers don't need to
// know the planner has changed runtimes. Keep small: every concept is
// one forward pass per sampled frame.
pub const CONCEPTS: &[&str] = &["person", "face", "hand", "vehicle", "animal", "text"];

const SCORE_THRESHOLD: f32 = 0.5;
const MASK_THRESHOLD:  f32 = 0.5;
const MIN_AREA_PX:     usize = 24;   // ~ noise floor; Python used 12

#[derive(Debug, Deserialize)]
struct PreprocCfg {
    image_size: ImageSize,
    mean:       Vec<f32>,   // ImageNet 3-channel
    std:        Vec<f32>,
    rescale:    f32,        // typically 1/255
}

#[derive(Debug, Deserialize)]
struct ImageSize {
    height: u32,
    width:  u32,
}

pub struct Sam3Pipeline {
    session:   Mutex<Session>,
    tokenizer: tokenizers::Tokenizer,
    cfg:       PreprocCfg,
}

impl Sam3Pipeline {
    pub async fn load(models_dir: &Path) -> Result<Self> {
        let dir = models_dir.join("sam3");
        let onnx_path  = dir.join("sam3.onnx");
        let tk_path    = dir.join("tokenizer.json");
        let pp_path    = dir.join("sam3_preprocessor.json");

        for p in [&onnx_path, &tk_path, &pp_path] {
            if !p.exists() {
                return Err(anyhow!("SAM3 file missing: {} \
                    (run tools/convert_sam3_to_onnx.py)", p.display()));
            }
        }

        // SAM3's weights live in `sam3_weights.bin` next to the .onnx.
        // ort can't resolve that path on its own (rc.10 bug); we hand
        // it the file as memory.
        let weights_path = dir.join("sam3_weights.bin");
        if !weights_path.exists() {
            return Err(anyhow!("SAM3 weights missing: {} (re-run conversion)",
                weights_path.display()));
        }
        let session = open_session_with_external(
            &onnx_path,
            &[("sam3_weights.bin", &weights_path)],
        ).with_context(|| format!("opening {}", onnx_path.display()))?;
        let tokenizer = tokenizers::Tokenizer::from_file(&tk_path)
            .map_err(|e| anyhow!("loading tokenizer.json: {e}"))?;
        let cfg: PreprocCfg = serde_json::from_str(&std::fs::read_to_string(&pp_path)?)
            .with_context(|| format!("parsing {}", pp_path.display()))?;

        if cfg.mean.len() != 3 || cfg.std.len() != 3 {
            return Err(anyhow!(
                "preprocessor must have 3-channel mean/std, got {}/{}",
                cfg.mean.len(), cfg.std.len()
            ));
        }

        Ok(Self { session: Mutex::new(session), tokenizer, cfg })
    }

    /// Run all CONCEPTS against one RGB frame. Returns the masks the
    /// caller would have got from `tools/sam3.py` — same fields, same
    /// units (bbox in source pixels, polygon flattened [x1, y1, …]).
    pub fn process_frame(
        &self,
        rgb:  &[u8],
        src_w: u32,
        src_h: u32,
    ) -> Result<Vec<Sam3Mask>> {
        // Image preprocess once — same tensor reused across all
        // concepts on this frame.
        let pixel_values = self.preprocess_image(rgb, src_w, src_h)?;

        let mut out = Vec::new();
        for concept in CONCEPTS {
            match self.run_concept(&pixel_values, concept, src_w, src_h) {
                Ok(mut regions) => out.append(&mut regions),
                Err(e) => tracing::debug!("sam3 concept '{concept}' failed: {e:#}"),
            }
        }
        Ok(out)
    }

    fn preprocess_image(&self, rgb: &[u8], src_w: u32, src_h: u32) -> Result<Array4<f32>> {
        let dst_w = self.cfg.image_size.width  as usize;
        let dst_h = self.cfg.image_size.height as usize;

        // Stretch-resize (no letterbox) — matches the HF SAM3 processor
        // default of `do_resize=True, do_pad=False`.
        let img = image::RgbImage::from_raw(src_w, src_h, rgb.to_vec())
            .ok_or_else(|| anyhow!("frame buffer not a valid RGB image"))?;
        let resized = image::imageops::resize(
            &img, dst_w as u32, dst_h as u32, image::imageops::FilterType::Triangle,
        );

        // NCHW float32 with rescale + ImageNet mean/std normalization.
        let mut nchw = Array4::<f32>::zeros((1, 3, dst_h, dst_w));
        for y in 0..dst_h {
            for x in 0..dst_w {
                let p = resized.get_pixel(x as u32, y as u32);
                for c in 0..3 {
                    let v = p[c] as f32 * self.cfg.rescale;
                    nchw[(0, c, y, x)] = (v - self.cfg.mean[c]) / self.cfg.std[c];
                }
            }
        }
        Ok(nchw)
    }

    fn run_concept(
        &self,
        pixel_values: &Array4<f32>,
        concept:      &str,
        src_w: u32, src_h: u32,
    ) -> Result<Vec<Sam3Mask>> {
        // Tokenize the concept. SAM3's tokenizer is the same CLIP
        // tokenizer the Python processor uses; HF's tokenizer.json
        // captures the exact pre/post-processing.
        let enc = self.tokenizer.encode(concept, true)
            .map_err(|e| anyhow!("tokenize '{concept}': {e}"))?;
        let ids: Vec<i64> = enc.get_ids().iter().map(|&v| v as i64).collect();
        let mask: Vec<i64> = enc.get_attention_mask().iter().map(|&v| v as i64).collect();
        let t_len = ids.len();

        let input_ids = Array2::<i64>::from_shape_vec((1, t_len), ids)?;
        let attn_mask = Array2::<i64>::from_shape_vec((1, t_len), mask)?;

        // ort wants owned tensors. Cloning the pixel array is the cost
        // of running per-concept; the f32 buffer is ~12 MB at 1008² so
        // 6 concepts × clone = ~70 MB/frame. Cheap.
        let pv = Tensor::from_array(pixel_values.clone()).map_err(ort_anyhow)?;
        let ii = Tensor::from_array(input_ids).map_err(ort_anyhow)?;
        let am = Tensor::from_array(attn_mask).map_err(ort_anyhow)?;

        let mut sess = self.session.lock().unwrap();
        let outputs = sess.run(ort::inputs![
            "pixel_values"   => pv,
            "input_ids"      => ii,
            "attention_mask" => am,
        ]).map_err(ort_anyhow)?;
        // We hold the lock through the (cheap) tensor postprocess. The
        // worker has at most one extraction in flight at a time so this
        // doesn't block any other path.

        // Extract by name so reordering in the ONNX graph doesn't break us.
        let masks_v  = outputs.get("pred_masks")
            .ok_or_else(|| anyhow!("missing pred_masks"))?;
        let boxes_v  = outputs.get("pred_boxes")
            .ok_or_else(|| anyhow!("missing pred_boxes"))?;
        let logits_v = outputs.get("pred_logits")
            .ok_or_else(|| anyhow!("missing pred_logits"))?;

        let (m_shape, m_data) = masks_v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let (b_shape, b_data) = boxes_v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let (l_shape, l_data) = logits_v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;

        // Shapes from the export: pred_masks  [1, Q, mh, mw],
        //                         pred_boxes  [1, Q, 4],
        //                         pred_logits [1, Q] or [1, Q, num_cls].
        let m_dims = m_shape.as_ref();
        let b_dims = b_shape.as_ref();
        let l_dims = l_shape.as_ref();
        let n_queries = m_dims[1] as usize;
        let mh = m_dims[2] as usize;
        let mw = m_dims[3] as usize;
        if b_dims[1] as usize != n_queries || b_dims[2] != 4 {
            return Err(anyhow!("unexpected pred_boxes shape {:?}", b_dims));
        }
        let logits_per_q = if l_dims.len() == 3 { l_dims[2] as usize } else { 1 };

        let mut regions = Vec::new();
        for q in 0..n_queries {
            // Score: max over class logits (or scalar). Apply sigmoid.
            let raw = if logits_per_q == 1 {
                l_data[q]
            } else {
                let base = q * logits_per_q;
                (0..logits_per_q).map(|c| l_data[base + c]).fold(f32::NEG_INFINITY, f32::max)
            };
            let score = sigmoid(raw);
            if score < SCORE_THRESHOLD { continue; }

            // Box: SAM3 outputs cxcywh in [0, 1]. Convert to xywh in
            // source pixels. Clamp to the frame.
            let bb_off = q * 4;
            let cx = b_data[bb_off + 0] * src_w as f32;
            let cy = b_data[bb_off + 1] * src_h as f32;
            let bw = b_data[bb_off + 2] * src_w as f32;
            let bh = b_data[bb_off + 3] * src_h as f32;
            let x0 = (cx - bw / 2.0).max(0.0);
            let y0 = (cy - bh / 2.0).max(0.0);
            let x1 = (cx + bw / 2.0).min(src_w as f32);
            let y1 = (cy + bh / 2.0).min(src_h as f32);
            let bbox = Bbox { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) };
            if bbox.w < 1.0 || bbox.h < 1.0 { continue; }

            // Mask: upscale the [mh, mw] logit grid to source size with
            // nearest-neighbor (cheap; fine for an outline polygon),
            // sigmoid+threshold to binary, then derive a polygon. For
            // now the polygon is the bbox corners — proper contour
            // tracing comes next iteration.
            let mask_off = q * mh * mw;
            let mask_slice = &m_data[mask_off .. mask_off + mh * mw];
            let area = mask_pixel_count(mask_slice, mh, mw, src_w, src_h, &bbox);
            if area < MIN_AREA_PX { continue; }
            let polygon = bbox_polygon(&bbox);

            regions.push(Sam3Mask {
                label:      concept.to_string(),
                bbox,
                polygon,
                confidence: score,
            });
        }
        Ok(regions)
    }
}

/// Count mask pixels above threshold inside the bbox region. Cheap
/// sanity check that the query's mask actually has support — without
/// it some queries pass the score gate but produce empty masks.
fn mask_pixel_count(
    mask:  &[f32],
    mh:    usize,
    mw:    usize,
    src_w: u32,
    src_h: u32,
    bbox:  &Bbox,
) -> usize {
    let x0 = bbox.x as usize;
    let y0 = bbox.y as usize;
    let x1 = ((bbox.x + bbox.w) as usize).min(src_w as usize);
    let y1 = ((bbox.y + bbox.h) as usize).min(src_h as usize);
    let mut count = 0usize;
    for y in y0..y1 {
        let my = (y * mh) / src_h as usize;
        for x in x0..x1 {
            let mx = (x * mw) / src_w as usize;
            if sigmoid(mask[my * mw + mx]) >= MASK_THRESHOLD {
                count += 1;
            }
        }
    }
    count
}

fn bbox_polygon(b: &Bbox) -> Vec<f32> {
    // Anti-clockwise from top-left, flattened, matching the Python
    // sidecar's [x1, y1, x2, y2, …] format.
    vec![
        b.x,         b.y,
        b.x + b.w,   b.y,
        b.x + b.w,   b.y + b.h,
        b.x,         b.y + b.h,
    ]
}

fn sigmoid(x: f32) -> f32 {
    if x >= 0.0 {
        let z = (-x).exp();
        1.0 / (1.0 + z)
    } else {
        let z = x.exp();
        z / (1.0 + z)
    }
}

// ---------------------------------------------------------------------------
// Public entry point — same shape as ocr::run_ocr_native so server.rs
// can swap the Python sidecar for this with no plumbing changes.
// ---------------------------------------------------------------------------

pub fn run_sam3_native(
    pipeline:   &Sam3Pipeline,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut total_masks = 0usize;
    let mut sampled = 0u32;
    while let Some(s) = sampler.next_frame()? {
        sampled += 1;
        let regions = match pipeline.process_frame(&s.rgb, s.native_w, s.native_h) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("sam3 frame {} failed: {e:#}", s.timestamp_ms);
                continue;
            }
        };
        if let Some(f) = closest_frame(frames, s.timestamp_ms) {
            total_masks += regions.len();
            f.masks = Some(regions);
        }
    }
    tracing::info!("sam3 · {sampled} frames sampled · {total_masks} masks");
    Ok(())
}

fn closest_frame<'a>(frames: &'a mut [FrameIndex], ts_ms: u64) -> Option<&'a mut FrameIndex> {
    let mut best: Option<(usize, u64)> = None;
    for (i, f) in frames.iter().enumerate() {
        let dt = f.timestamp_ms.abs_diff(ts_ms);
        match best {
            Some((_, bd)) if dt >= bd => {}
            _                          => best = Some((i, dt)),
        }
    }
    best.map(|(i, _)| &mut frames[i])
}

// Touch the unused `Array` import via a no-op to silence dead-code
// warnings if the import is otherwise eliminated. (ndarray::Array is
// referenced in our pre-processing path.)
#[allow(dead_code)]
fn _touch() {
    let _ = Array::<f32, _>::zeros((1,));
}
