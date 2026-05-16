//! Face recognition via ArcFace (InsightFace `buffalo_s` recognition
//! head — `w600k_mbf.onnx`, MobileFaceNet, ~13 MB, 512-d output).
//!
//! Why this exists: the face_head gives us bboxes; we don't get
//! identity. ArcFace produces a 512-d embedding per face such that
//! cosine similarity ≥ ~0.55 ≈ "same person" across different frames,
//! poses, and clips. With this we can:
//!   - Track the same person across cuts within a clip even when
//!     DINO-feature tracking loses them (occlusion, big pose change).
//!   - Cluster identities at the project level (the `videoPeople`
//!     table in the PRD).
//!   - Link a face to a speaker across long-form pieces.
//!
//! Per-frame flow:
//!   1. Walk frames; for each face object, crop the bbox at native
//!      resolution from the source video (one decode pass, same
//!      sampler API as OCR / SAM3).
//!   2. Resize the crop to 112×112, normalize `(p - 127.5) / 127.5`,
//!      stack as NCHW float32.
//!   3. Run ArcFace, L2-normalize the 512-d output, attach to the
//!      DetectedObject.
//!
//! Note on alignment: canonical ArcFace expects a 5-landmark face
//! alignment (eyes / nose / mouth corners). We don't have landmarks
//! yet, so we use a center crop with 25 % padding around the head
//! bbox. Accuracy is a few points lower than landmark-aligned
//! recognition; good enough for cross-clip identity. A future
//! `landmarks.rs` head can produce the 5 points and we'll switch to
//! aligned crops without changing this file's API.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::Array4;
use ort::session::Session;
use ort::value::Tensor;

use crate::inference::{open_session, open_session_cpu, ort_anyhow};
use crate::types::{DetectedObject, FrameIndex};

const CROP_SIZE: usize = 112;
const PIXEL_MEAN: f32 = 127.5;
const PIXEL_STD:  f32 = 127.5;

/// Padding ratio added on each side of the face bbox before cropping.
/// 0.25 gives the recognizer some context (hairline / chin) without
/// drowning the face. Matches what landmark-aligned ArcFace sees in
/// effective field of view.
const BBOX_PAD: f32 = 0.25;

pub struct FaceRecPipeline {
    session: Mutex<Session>,
}

impl FaceRecPipeline {
    pub async fn load(models_dir: &Path) -> Result<Self> {
        let onnx = models_dir.join("face_rec").join("arcface_buffalo_s.onnx");
        if !onnx.exists() {
            return Err(anyhow!("face_rec model missing: {} \
                (run tools/fetch_arcface_onnx.py)", onnx.display()));
        }
        // ArcFace is ~13 MB and CoreML wins decisively here:
        //   CoreML:  278 ms / 111 faces  (~2.5 ms/face)
        //   CPU:    1085 ms / 111 faces  (~9.8 ms/face, 3.9× slower)
        // The CoreML-overhead-beats-inference regression we hit on the
        // 3-8 MB trained heads doesn't reproduce here. Crossover for
        // the worker is roughly 10 MB; below that go CPU, above CoreML.
        // Override via FACE_REC_EP=cpu if you need to A/B.
        let force_cpu = std::env::var("FACE_REC_EP").as_deref() == Ok("cpu");
        let session = if force_cpu {
            open_session_cpu(&onnx)
        } else {
            open_session(&onnx)
        }.with_context(|| format!("opening {}", onnx.display()))?;
        Ok(Self { session: Mutex::new(session) })
    }

    /// Runs ArcFace on one already-cropped 112×112 face. Returns a
    /// L2-normalized 512-d embedding.
    fn embed_one(&self, crop_rgb: &[u8]) -> Result<Vec<f32>> {
        let mut nchw = Array4::<f32>::zeros((1, 3, CROP_SIZE, CROP_SIZE));
        for y in 0..CROP_SIZE {
            for x in 0..CROP_SIZE {
                let off = (y * CROP_SIZE + x) * 3;
                for c in 0..3 {
                    let v = crop_rgb[off + c] as f32;
                    nchw[(0, c, y, x)] = (v - PIXEL_MEAN) / PIXEL_STD;
                }
            }
        }
        let input = Tensor::from_array(nchw).map_err(ort_anyhow)?;
        let mut sess = self.session.lock().unwrap();
        let out = sess.run(ort::inputs!["input.1" => input]).map_err(ort_anyhow)?;
        // The output is the first (and only) tensor — ArcFace ONNXs
        // export it under various names ("683", "fc1", …) so look up
        // by index instead of name.
        let v = out.iter().next()
            .ok_or_else(|| anyhow!("face_rec returned no outputs"))?
            .1;
        let (shape, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims = shape.as_ref();
        if dims.len() != 2 || dims[0] != 1 || dims[1] != 512 {
            return Err(anyhow!("unexpected face_rec output shape {:?}", dims));
        }
        let mut emb = data.to_vec();
        l2_normalize(&mut emb);
        Ok(emb)
    }
}

/// Public entry — same shape as run_ocr_native / run_sam3_native.
/// Walks the video at native resolution, crops every face object on
/// every sampled frame, attaches `face_embedding`. Failure on a
/// single face is non-fatal; the embedding for that object stays None.
pub fn run_face_rec_native(
    pipeline:   &FaceRecPipeline,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    // Sample at native res so face crops keep enough pixels for
    // recognition. ArcFace's 112×112 input is small but a bbox of 50
    // pixels wide on a 1080p source is plenty; on a 720p it's tighter.
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut faces_seen = 0u32;
    let mut faces_embedded = 0u32;

    while let Some(s) = sampler.next_frame()? {
        let Some(frame_idx) = nearest_frame_idx(frames, s.timestamp_ms) else { continue };
        let face_objects: Vec<usize> = frames[frame_idx].objects.iter().enumerate()
            .filter(|(_, o)| o.label == "face")
            .map(|(i, _)| i)
            .collect();
        if face_objects.is_empty() { continue; }

        for obj_i in face_objects {
            faces_seen += 1;
            let bbox = frames[frame_idx].objects[obj_i].bbox.clone();
            match crop_face_to_arcface(&s.rgb, s.native_w, s.native_h, &bbox) {
                Some(crop) => {
                    match pipeline.embed_one(&crop) {
                        Ok(emb) => {
                            frames[frame_idx].objects[obj_i].face_embedding = Some(emb);
                            faces_embedded += 1;
                        }
                        Err(e) => tracing::debug!("face_rec embed failed: {e:#}"),
                    }
                }
                None => tracing::debug!("face_rec: bbox out of bounds, skipping"),
            }
        }
    }

    tracing::info!(
        "face_rec · {faces_embedded}/{faces_seen} faces embedded ({} frames)",
        frames.len()
    );
    Ok(())
}

fn crop_face_to_arcface(
    rgb:    &[u8],
    src_w:  u32,
    src_h:  u32,
    bbox:   &crate::types::Bbox,
) -> Option<Vec<u8>> {
    // Pad the bbox to give ArcFace ~25 % context on each side.
    let pad_w = bbox.w * BBOX_PAD;
    let pad_h = bbox.h * BBOX_PAD;
    let x0 = (bbox.x - pad_w).max(0.0).floor() as u32;
    let y0 = (bbox.y - pad_h).max(0.0).floor() as u32;
    let x1 = (bbox.x + bbox.w + pad_w).min(src_w as f32).ceil() as u32;
    let y1 = (bbox.y + bbox.h + pad_h).min(src_h as f32).ceil() as u32;
    if x1 <= x0 || y1 <= y0 { return None; }

    let img = image::RgbImage::from_raw(src_w, src_h, rgb.to_vec())?;
    let view = image::imageops::crop_imm(&img, x0, y0, x1 - x0, y1 - y0).to_image();
    let resized = image::imageops::resize(
        &view, CROP_SIZE as u32, CROP_SIZE as u32, image::imageops::FilterType::Triangle,
    );
    Some(resized.into_raw())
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

fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-8);
    for x in v.iter_mut() { *x /= norm; }
}

/// Cosine similarity between two L2-normalized embeddings. With
/// l2_normalize applied on both, this reduces to a dot product.
/// Threshold ≥ 0.55 ≈ same person; tune with calibration data.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Pretty Debug omits the 512-d vector contents from logs.
impl std::fmt::Debug for FaceRecPipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FaceRecPipeline(arcface_buffalo_s)")
    }
}

// Avoids "unused" warning when face_rec is built but no other module
// happens to call cosine() yet.
#[allow(dead_code)]
fn _exports() { let _ = cosine; }

// Keeps the unused-import lint quiet during development.
#[allow(dead_code)]
fn _types_used(_: &DetectedObject) {}
