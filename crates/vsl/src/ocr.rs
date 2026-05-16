//! OCR pipeline — ort/Rust, no Python at runtime.
//!
//! Two ONNX models from RapidOCR's mirror of PaddleOCR:
//!   • detection — DBNet probability map → contours → quad polygons
//!   • recognition — CTC decode of cropped text patches
//!
//! Optional angle classifier is intentionally skipped for v0; horizontal
//! text gets +90% of cases right and the cls pass adds ~25% to inference
//! time per region for marginal gain.
//!
//! Models live under `models/ocr/` and are downloaded via hf-hub on
//! first run. Switch language by setting `REFRAME_OCR_LANG` (default
//! "en"); the rec model + charset swap together.

use crate::inference::{open_session, ort_anyhow};
use crate::types::{Bbox, FrameIndex, TextRegion};
use anyhow::{anyhow, Context, Result};
use ndarray::{Array4, ArrayView4};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// Model files live locally under `models/ocr/<lang>/` after a one-time
// conversion from PaddleX to ONNX (`tools/convert_paddle_ocr_to_onnx.py`).
// ---------------------------------------------------------------------------

fn dict_filename_for(lang: &str) -> &'static str {
    match lang {
        "ch" | "chi"      => "ch_PP-OCRv5_dict.txt",
        "korean" | "ko"   => "korean_PP-OCRv5_dict.txt",
        "japan"  | "ja"   => "japan_PP-OCRv5_dict.txt",
        _                 => "en_PP-OCRv5_dict.txt",
    }
}

// ---------------------------------------------------------------------------
// Pipeline
// ---------------------------------------------------------------------------

pub struct OcrPipeline {
    det:      Mutex<Session>,
    rec:      Mutex<Session>,
    charset:  Vec<String>,        // index → token; index 0 is CTC blank
    rec_h:    usize,              // recognition input height (typically 48)
    /// Detection input is dynamically sized to the nearest multiple of 32
    /// up to this max. Larger = more text caught but slower.
    det_max:  usize,
}

impl OcrPipeline {
    pub async fn load(models_dir: &Path, _hf_token: &str, lang: &str) -> Result<Self> {
        let dir = models_dir.join("ocr").join(lang);
        let det_path     = dir.join("det.onnx");
        let rec_path     = dir.join("rec.onnx");
        let charset_path = dir.join(dict_filename_for(lang));

        if !det_path.exists() || !rec_path.exists() || !charset_path.exists() {
            return Err(anyhow!(
                "OCR models not converted for lang={lang} at {}.\n\
                 Run: REFRAME_OCR_LANG={lang} \
                 .venv/bin/python tools/convert_paddle_ocr_to_onnx.py",
                dir.display()));
        }

        // Both sessions go through open_session so they pick up the
        // CoreML EP on macOS (Apple GPU / Neural Engine). Without this
        // OCR was running pure CPU at ~1500 ms/frame; with CoreML and
        // the smaller det input below it should drop substantially.
        let det = open_session(&det_path)
            .with_context(|| format!("loading {}", det_path.display()))?;
        let rec = open_session(&rec_path)
            .with_context(|| format!("loading {}", rec_path.display()))?;

        let raw = std::fs::read_to_string(&charset_path)
            .with_context(|| format!("reading {}", charset_path.display()))?;
        // PaddleOCR convention: the file has one token per line; CTC blank
        // is implicit at index 0, and we append a synthetic " " at the end
        // (some charsets ship without trailing space).
        let mut charset: Vec<String> = std::iter::once(String::from("[blank]"))
            .chain(raw.lines().map(String::from))
            .collect();
        if !charset.iter().any(|c| c == " ") {
            charset.push(" ".into());
        }

        Ok(Self {
            det:     Mutex::new(det),
            rec:     Mutex::new(rec),
            charset,
            rec_h:   48,
            // 640 max edge keeps detection ~2.25× faster than 960 with
            // negligible recall loss for typical chyron / on-screen
            // text. DBNet's stride is 32, so 640 = 20 strides; plenty
            // of resolution for sub-100-px text.
            det_max: 640,
        })
    }

    /// Run detection + recognition on one RGB frame. Returns text regions
    /// in source-pixel coordinates.
    pub fn process_frame(&self, rgb: &[u8], width: u32, height: u32) -> Result<Vec<TextRegion>> {
        let boxes = self.detect(rgb, width, height)?;
        let mut out = Vec::with_capacity(boxes.len());
        for b in boxes {
            let crop = crop_box(rgb, width as usize, height as usize, &b);
            if crop.is_none() { continue; }
            let (cw, ch, pixels) = crop.unwrap();
            match self.recognize(&pixels, cw, ch) {
                Ok((text, conf)) if !text.trim().is_empty() => {
                    out.push(TextRegion {
                        text,
                        bbox:       b,
                        confidence: conf,
                        is_overlay: None,    // filled in by post-process below
                    });
                }
                Ok(_)  => {}
                Err(e) => tracing::debug!("ocr recognize skip: {e:#}"),
            }
        }
        Ok(out)
    }

    // ---- detection (DBNet) ----------------------------------------------

    fn detect(&self, rgb: &[u8], width: u32, height: u32) -> Result<Vec<Bbox>> {
        // Resize so the longer edge is ≤ det_max and both dims are
        // multiples of 32 (DBNet stride).
        let (rw, rh, resized) = resize_for_det(rgb, width, height, self.det_max);
        let nchw = preprocess_det(&resized, rw, rh);

        let input = Tensor::from_array(nchw).map_err(ort_anyhow)?;
        let mut s = self.det.lock().map_err(|_| anyhow!("det session poisoned"))?;
        let outputs = s.run(ort::inputs!["x" => input]).map_err(ort_anyhow)?;
        let out_val = outputs.iter().next()
            .ok_or_else(|| anyhow!("det: no outputs"))?
            .1;
        let (shape, data) = out_val.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        if dims.len() != 4 || dims[0] != 1 || dims[1] != 1 {
            return Err(anyhow!("det output shape unexpected: {dims:?}"));
        }
        let (h, w) = (dims[2], dims[3]);
        let prob = data.to_vec();

        // Threshold + connected-component bboxes. Less precise than full
        // DBNet polygon expansion (Vatti clipping) but ~10× simpler and
        // good enough for finding text *regions*; the recognition step
        // tolerates some box looseness. Upgrade to polygon expansion when
        // accuracy matters more.
        let boxes = bboxes_from_prob_map(&prob, w, h, 0.30);

        // Map back to source coords.
        let sx = width  as f32 / rw as f32;
        let sy = height as f32 / rh as f32;
        Ok(boxes.into_iter().map(|b| Bbox {
            x: b.x * sx, y: b.y * sy, w: b.w * sx, h: b.h * sy,
        }).collect())
    }

    // ---- recognition (CTC) ----------------------------------------------

    fn recognize(&self, rgb: &[u8], width: usize, height: usize) -> Result<(String, f32)> {
        // PP-OCRv5 rec input: (1, 3, 48, W) where W is dynamic. We
        // resize keeping aspect, padding to a target width that's a
        // multiple of 8 (the model's downsample factor).
        let target_h = self.rec_h;
        let target_w = ((width as f32 / height as f32) * target_h as f32).ceil() as usize;
        let target_w = target_w.max(16).min(640);
        let target_w = ((target_w + 7) / 8) * 8;
        let nchw = preprocess_rec(rgb, width, height, target_w, target_h);

        let input = Tensor::from_array(nchw).map_err(ort_anyhow)?;
        let mut s = self.rec.lock().map_err(|_| anyhow!("rec session poisoned"))?;
        let outputs = s.run(ort::inputs!["x" => input]).map_err(ort_anyhow)?;
        let out_val = outputs.iter().next()
            .ok_or_else(|| anyhow!("rec: no outputs"))?
            .1;
        let (shape, data) = out_val.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        // rec output is (B, T, V) where V = charset size.
        if dims.len() != 3 || dims[0] != 1 {
            return Err(anyhow!("rec output shape unexpected: {dims:?}"));
        }
        let (t, v) = (dims[1], dims[2]);

        // CTC decode: per timestep argmax, collapse runs, drop blanks.
        let mut text = String::new();
        let mut confidences = Vec::with_capacity(t);
        let mut prev = usize::MAX;
        for ti in 0..t {
            let row = &data[ti * v..(ti + 1) * v];
            let (best, &maxv) = row.iter().enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap();
            if best != 0 && best != prev && best < self.charset.len() {
                text.push_str(&self.charset[best]);
                confidences.push(maxv);
            }
            prev = best;
        }
        let conf = if confidences.is_empty() {
            0.0
        } else {
            confidences.iter().copied().sum::<f32>() / confidences.len() as f32
        };
        Ok((text, conf))
    }
}

// ---------------------------------------------------------------------------
// Public entry point — slots into analysis pipeline alongside DINO/heads
// ---------------------------------------------------------------------------

/// Run OCR over every sampled frame in `frames`. Walks the video at
/// `every_ms` cadence at native resolution (so text stays readable),
/// runs detection + recognition on each, attaches results to the
/// closest pre-existing FrameIndex by timestamp.
pub fn run_ocr_native(
    pipeline:   &OcrPipeline,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    // None = native resolution; OCR needs full detail to read small text.
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut native_w = 0u32;
    let mut native_h = 0u32;
    let mut sampled = 0u32;
    while let Some(s) = sampler.next_frame()? {
        native_w = s.native_w;
        native_h = s.native_h;
        sampled += 1;
        if let Some(f) = closest_frame(frames, s.timestamp_ms) {
            match pipeline.process_frame(&s.rgb, s.width, s.height) {
                Ok(regions) => f.text_regions = regions,
                Err(e)      => tracing::warn!("ocr frame {} failed: {e:#}", s.timestamp_ms),
            }
        }
    }
    let total_regions: usize = frames.iter().map(|f| f.text_regions.len()).sum();
    tracing::info!("ocr · {sampled} frames sampled · {total_regions} text regions");

    // Overlay-vs-context heuristic: recurring same-text-same-position
    // counts as overlay; chyron / lower-third position counts even on
    // a single frame.
    classify_overlays(frames, native_w as f32, native_h as f32);
    Ok(())
}

fn classify_overlays(frames: &mut [FrameIndex], img_w: f32, img_h: f32) {
    use std::collections::HashMap;
    if img_w <= 0.0 || img_h <= 0.0 { return; }

    let mut freq: HashMap<(String, i32, i32), u32> = HashMap::new();
    for f in frames.iter() {
        for r in &f.text_regions {
            let cx = (r.bbox.x + r.bbox.w / 2.0) / img_w;
            let cy = (r.bbox.y + r.bbox.h / 2.0) / img_h;
            let key = (r.text.trim().to_lowercase(), (cx * 8.0) as i32, (cy * 8.0) as i32);
            *freq.entry(key).or_insert(0) += 1;
        }
    }
    for f in frames.iter_mut() {
        for r in &mut f.text_regions {
            let cx = (r.bbox.x + r.bbox.w / 2.0) / img_w;
            let cy = (r.bbox.y + r.bbox.h / 2.0) / img_h;
            let key = (r.text.trim().to_lowercase(), (cx * 8.0) as i32, (cy * 8.0) as i32);
            let recurring     = *freq.get(&key).unwrap_or(&0) >= 3;
            let in_chyron     = cy < 0.15;
            let in_lowerthird = cy > 0.65;
            r.is_overlay = Some(recurring || in_chyron || in_lowerthird);
        }
    }
}

fn closest_frame(frames: &mut [FrameIndex], ts_ms: u64) -> Option<&mut FrameIndex> {
    if frames.is_empty() { return None; }
    let mut best_i = 0;
    let mut best_gap = u64::MAX;
    for (i, f) in frames.iter().enumerate() {
        let gap = (f.timestamp_ms as i64 - ts_ms as i64).unsigned_abs();
        if gap < best_gap { best_gap = gap; best_i = i; }
    }
    if best_gap > 500 { None } else { Some(&mut frames[best_i]) }
}

// ---------------------------------------------------------------------------
// Image preprocessing helpers
// ---------------------------------------------------------------------------

/// Resize for detection: keep aspect, snap both dims to multiples of 32,
/// clamp longer edge to `max`. Returns (new_w, new_h, new_rgb).
fn resize_for_det(rgb: &[u8], w: u32, h: u32, max: usize) -> (u32, u32, Vec<u8>) {
    let scale = (max as f32 / w.max(h) as f32).min(1.0);
    let mut nw = ((w as f32 * scale).round() as u32).max(32);
    let mut nh = ((h as f32 * scale).round() as u32).max(32);
    nw = (nw / 32) * 32;
    nh = (nh / 32) * 32;

    let img = image::RgbImage::from_raw(w, h, rgb.to_vec()).expect("rgb buf");
    let resized = image::imageops::resize(
        &img, nw, nh, image::imageops::FilterType::Triangle,
    );
    (nw, nh, resized.into_raw())
}

/// Detection preprocess — ImageNet normalize, NCHW float.
fn preprocess_det(rgb: &[u8], w: u32, h: u32) -> Array4<f32> {
    let mean = [0.485f32, 0.456, 0.406];
    let std  = [0.229f32, 0.224, 0.225];
    let mut a = Array4::<f32>::zeros((1, 3, h as usize, w as usize));
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 3;
            for c in 0..3 {
                let v = rgb[i + c] as f32 / 255.0;
                a[[0, c, y, x]] = (v - mean[c]) / std[c];
            }
        }
    }
    a
}

/// Recognition preprocess — resize to (target_h, target_w), normalize
/// to [-1, 1], NCHW float. Right-pad with white if aspect makes the
/// resized width less than target_w.
fn preprocess_rec(rgb: &[u8], src_w: usize, src_h: usize,
                  target_w: usize, target_h: usize) -> Array4<f32>
{
    let resized_w = ((src_w as f32 / src_h as f32) * target_h as f32).ceil() as usize;
    let resized_w = resized_w.max(1).min(target_w);

    let img = image::RgbImage::from_raw(src_w as u32, src_h as u32, rgb.to_vec())
        .expect("rgb buf");
    let resized = image::imageops::resize(
        &img, resized_w as u32, target_h as u32,
        image::imageops::FilterType::Triangle,
    );

    let mut a = Array4::<f32>::zeros((1, 3, target_h, target_w));
    for y in 0..target_h {
        for x in 0..target_w {
            let (r, g, b) = if x < resized_w {
                let p = resized.get_pixel(x as u32, y as u32);
                (p[0], p[1], p[2])
            } else {
                (255, 255, 255)
            };
            a[[0, 0, y, x]] = (r as f32 / 255.0 - 0.5) / 0.5;
            a[[0, 1, y, x]] = (g as f32 / 255.0 - 0.5) / 0.5;
            a[[0, 2, y, x]] = (b as f32 / 255.0 - 0.5) / 0.5;
        }
    }
    a
}

/// Crop a tightly-axis-aligned subregion from RGB. Returns (cw, ch, pixels)
/// or None if the box is degenerate. The bbox is in source-pixel coords.
fn crop_box(rgb: &[u8], src_w: usize, src_h: usize, b: &Bbox) -> Option<(usize, usize, Vec<u8>)> {
    let x0 = (b.x as i32).max(0) as usize;
    let y0 = (b.y as i32).max(0) as usize;
    let x1 = ((b.x + b.w) as i32).min(src_w as i32) as usize;
    let y1 = ((b.y + b.h) as i32).min(src_h as i32) as usize;
    if x1 <= x0 || y1 <= y0 { return None; }
    let cw = x1 - x0;
    let ch = y1 - y0;
    if cw < 6 || ch < 6 { return None; }

    let mut out = Vec::with_capacity(cw * ch * 3);
    for y in y0..y1 {
        let row_start = (y * src_w + x0) * 3;
        let row_end   = (y * src_w + x1) * 3;
        out.extend_from_slice(&rgb[row_start..row_end]);
    }
    Some((cw, ch, out))
}

// ---------------------------------------------------------------------------
// DBNet postprocess (lightweight): threshold the prob map, find connected
// components, emit their bounding rects.
// ---------------------------------------------------------------------------

fn bboxes_from_prob_map(prob: &[f32], w: usize, h: usize, thresh: f32) -> Vec<Bbox> {
    // 4-connected flood fill over thresholded pixels.
    let mut seen = vec![false; w * h];
    let mut boxes = Vec::new();
    for start in 0..w * h {
        if seen[start] || prob[start] < thresh { continue; }
        let mut stack = vec![start];
        let mut min_x = usize::MAX;
        let mut min_y = usize::MAX;
        let mut max_x = 0;
        let mut max_y = 0;
        while let Some(idx) = stack.pop() {
            if seen[idx] { continue; }
            seen[idx] = true;
            if prob[idx] < thresh { continue; }
            let (y, x) = (idx / w, idx % w);
            if x < min_x { min_x = x; }
            if y < min_y { min_y = y; }
            if x > max_x { max_x = x; }
            if y > max_y { max_y = y; }
            if x > 0     { stack.push(idx - 1); }
            if x + 1 < w { stack.push(idx + 1); }
            if y > 0     { stack.push(idx - w); }
            if y + 1 < h { stack.push(idx + w); }
        }
        let bw = (max_x + 1).saturating_sub(min_x);
        let bh = (max_y + 1).saturating_sub(min_y);
        if bw < 8 || bh < 8 { continue; }
        // Slight outset — DBNet probability tends to be conservative.
        let pad_x = (bw as f32 * 0.10) as usize;
        let pad_y = (bh as f32 * 0.30) as usize;
        let x = min_x.saturating_sub(pad_x);
        let y = min_y.saturating_sub(pad_y);
        let bw = (bw + 2 * pad_x).min(w - x);
        let bh = (bh + 2 * pad_y).min(h - y);
        boxes.push(Bbox {
            x: x as f32, y: y as f32, w: bw as f32, h: bh as f32,
        });
    }
    boxes
}

#[allow(dead_code)]
fn _force_keep(_a: ArrayView4<f32>) {}
