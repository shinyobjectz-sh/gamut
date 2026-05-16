//! Pose estimation via YOLOv8n-pose (Ultralytics, ~13 MB ONNX).
//!
//! Output: 17 COCO keypoints per detected person — nose, eyes, ears,
//! shoulders, elbows, wrists, hips, knees, ankles. Each keypoint is
//! (x, y, confidence) in source-image pixels.
//!
//! Why YOLOv8-pose vs MoveNet: MoveNet's HF mirrors gate downloads,
//! and YOLOv8-pose ships ONNX directly via Ultralytics. Same 17-COCO
//! topology, similar speed on CoreML, slightly larger but a 13 MB
//! difference is negligible. If you want MoveNet, swap the loader —
//! the post-processing stays.
//!
//! Per-frame flow:
//!   1. Sample at the same 250 ms cadence as DINO (native resolution).
//!   2. Letterbox-resize to 640×640, run inference.
//!   3. Decode YOLO output (`[1, 56, 8400]`) — 4 bbox + 1 obj-conf + 51
//!      keypoint values per anchor — to a list of (bbox, score, kpts).
//!   4. NMS at IoU 0.45.
//!   5. Match each surviving detection to the closest body-labelled
//!      DetectedObject by IoU; attach keypoints to that object. We do
//!      not add new objects — pose annotates existing detections.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use ndarray::Array4;
use ort::session::Session;
use ort::value::Tensor;

use crate::inference::{open_session, ort_anyhow};
use crate::types::{Bbox, FrameIndex, PoseKeypoint};

const INPUT_SIZE:  usize = 640;
const NUM_KPTS:    usize = 17;
const SCORE_THR:   f32 = 0.5;
const NMS_IOU:     f32 = 0.45;
const KPT_CONF_THR: f32 = 0.30;

/// Minimum IoU required to bind a YOLO-pose detection to an existing
/// body-labelled DetectedObject. Below this we drop the keypoints —
/// better to be empty than to attach a stranger's pose.
const ATTACH_IOU_THR: f32 = 0.30;

pub struct PosePipeline {
    session: Mutex<Session>,
}

impl PosePipeline {
    pub async fn load(models_dir: &Path) -> Result<Self> {
        let onnx = models_dir.join("pose").join("yolov8n-pose.onnx");
        if !onnx.exists() {
            return Err(anyhow!("pose model missing: {} \
                (run tools/fetch_movenet_onnx.py)", onnx.display()));
        }
        let session = open_session(&onnx)
            .with_context(|| format!("opening {}", onnx.display()))?;
        Ok(Self { session: Mutex::new(session) })
    }

    /// Run YOLO on one full RGB frame; return all surviving
    /// (bbox-in-source-coords, score, keypoints) triples.
    pub fn process_frame(
        &self,
        rgb:    &[u8],
        src_w:  u32,
        src_h:  u32,
    ) -> Result<Vec<PoseDetection>> {
        let (input, scale, dx, dy) = letterbox_to_nchw(rgb, src_w, src_h, INPUT_SIZE)?;
        let tensor = Tensor::from_array(input).map_err(ort_anyhow)?;

        let mut sess = self.session.lock().unwrap();
        let outs = sess.run(ort::inputs!["images" => tensor]).map_err(ort_anyhow)?;
        let v = outs.iter().next()
            .ok_or_else(|| anyhow!("pose returned no outputs"))?
            .1;
        let (shape, data) = v.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims = shape.as_ref();
        // Expected [1, 56, N] with 56 = 4 bbox + 1 conf + 17×3 kpts
        if dims.len() != 3 || dims[0] != 1 || dims[1] != 56 {
            return Err(anyhow!("unexpected pose output shape {:?}", dims));
        }
        let n_anchors = dims[2] as usize;

        // YOLO output is in pre-NMS form. Walk anchors, filter by score,
        // map back from 640×640 letterbox to source coords.
        let mut dets: Vec<PoseDetection> = Vec::new();
        for i in 0..n_anchors {
            // Channel-major layout: data[c * N + i]
            let cx_lb = data[0 * n_anchors + i];
            let cy_lb = data[1 * n_anchors + i];
            let w_lb  = data[2 * n_anchors + i];
            let h_lb  = data[3 * n_anchors + i];
            let conf  = data[4 * n_anchors + i];
            if conf < SCORE_THR { continue; }

            // Letterbox → source pixels.
            let cx = (cx_lb - dx) / scale;
            let cy = (cy_lb - dy) / scale;
            let w  = w_lb / scale;
            let h  = h_lb / scale;
            let x0 = (cx - w / 2.0).max(0.0);
            let y0 = (cy - h / 2.0).max(0.0);
            let bx = (cx + w / 2.0).min(src_w as f32);
            let by = (cy + h / 2.0).min(src_h as f32);
            let bbox = Bbox { x: x0, y: y0, w: (bx - x0).max(0.0), h: (by - y0).max(0.0) };
            if bbox.w < 1.0 || bbox.h < 1.0 { continue; }

            let mut keypoints = Vec::with_capacity(NUM_KPTS);
            for k in 0..NUM_KPTS {
                let off = 5 + k * 3;
                let kx_lb = data[(off + 0) * n_anchors + i];
                let ky_lb = data[(off + 1) * n_anchors + i];
                let kc    = data[(off + 2) * n_anchors + i];
                let kx = (kx_lb - dx) / scale;
                let ky = (ky_lb - dy) / scale;
                keypoints.push(PoseKeypoint { x: kx, y: ky, confidence: kc });
            }

            dets.push(PoseDetection { bbox, score: conf, keypoints });
        }

        Ok(nms(dets, NMS_IOU))
    }
}

#[derive(Debug, Clone)]
pub struct PoseDetection {
    pub bbox:      Bbox,
    pub score:     f32,
    pub keypoints: Vec<PoseKeypoint>,
}

// ---------------------------------------------------------------------------
// Public entry — same shape as run_face_rec_native / run_ocr_native.
// ---------------------------------------------------------------------------

pub fn run_pose_native(
    pipeline:   &PosePipeline,
    video_path: &str,
    every_ms:   u64,
    frames:     &mut [FrameIndex],
) -> Result<()> {
    let mut sampler = crate::sampler::Sampler::open(video_path, every_ms, None)?;
    let mut sampled = 0u32;
    let mut attached = 0u32;
    while let Some(s) = sampler.next_frame()? {
        sampled += 1;
        let dets = match pipeline.process_frame(&s.rgb, s.native_w, s.native_h) {
            Ok(d) => d,
            Err(e) => { tracing::warn!("pose frame {} failed: {e:#}", s.timestamp_ms); continue; }
        };
        let Some(idx) = nearest_frame_idx(frames, s.timestamp_ms) else { continue };

        for det in dets {
            // Match YOLO detection to our existing body / face object.
            // Bias toward bodies (YOLO-pose detects whole persons), but
            // accept face matches when no body is present.
            let best = best_iou_match(&frames[idx], &det.bbox);
            if let Some((obj_i, iou)) = best {
                if iou >= ATTACH_IOU_THR {
                    // Drop low-conf keypoints — better an empty slot
                    // than a phantom anchor at (0, 0).
                    let cleaned: Vec<PoseKeypoint> = det.keypoints.iter()
                        .map(|k| if k.confidence < KPT_CONF_THR {
                            PoseKeypoint { x: 0.0, y: 0.0, confidence: 0.0 }
                        } else { k.clone() })
                        .collect();
                    frames[idx].objects[obj_i].pose_keypoints = Some(cleaned);
                    attached += 1;
                }
            }
        }
    }
    tracing::info!("pose · {sampled} frames sampled · {attached} bodies posed");
    Ok(())
}

// ---------------------------------------------------------------------------
// Pre/post helpers
// ---------------------------------------------------------------------------

/// Letterbox-resize an RGB buffer to [INPUT, INPUT] preserving aspect
/// ratio. Returns NCHW float32 with /255 scaling, plus (scale, dx, dy)
/// so caller can map predictions back to source coordinates.
fn letterbox_to_nchw(
    rgb:    &[u8],
    src_w:  u32,
    src_h:  u32,
    target: usize,
) -> Result<(Array4<f32>, f32, f32, f32)> {
    let img = image::RgbImage::from_raw(src_w, src_h, rgb.to_vec())
        .ok_or_else(|| anyhow!("frame buffer is not a valid RGB image"))?;
    let scale = (target as f32 / src_w as f32).min(target as f32 / src_h as f32);
    let new_w = (src_w as f32 * scale).round() as u32;
    let new_h = (src_h as f32 * scale).round() as u32;
    let resized = image::imageops::resize(
        &img, new_w, new_h, image::imageops::FilterType::Triangle,
    );

    // Centered letterbox in a gray-114 canvas (Ultralytics default).
    let dx = ((target as u32 - new_w) / 2) as f32;
    let dy = ((target as u32 - new_h) / 2) as f32;

    let mut nchw = Array4::<f32>::from_elem((1, 3, target, target), 114.0 / 255.0);
    for y in 0..new_h as usize {
        for x in 0..new_w as usize {
            let p = resized.get_pixel(x as u32, y as u32);
            for c in 0..3 {
                nchw[(0, c, y + dy as usize, x + dx as usize)] = p[c] as f32 / 255.0;
            }
        }
    }
    Ok((nchw, scale, dx, dy))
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

fn best_iou_match(frame: &FrameIndex, query: &Bbox) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (i, o) in frame.objects.iter().enumerate() {
        // Prefer matching to person/body objects, but allow face.
        if !(o.label == "person" || o.label == "face") { continue; }
        let iou = iou_xywh(query, &o.bbox);
        if iou > best.map(|(_, v)| v).unwrap_or(0.0) {
            best = Some((i, iou));
        }
    }
    best
}

fn iou_xywh(a: &Bbox, b: &Bbox) -> f32 {
    let ax2 = a.x + a.w;
    let ay2 = a.y + a.h;
    let bx2 = b.x + b.w;
    let by2 = b.y + b.h;
    let ix = (ax2.min(bx2) - a.x.max(b.x)).max(0.0);
    let iy = (ay2.min(by2) - a.y.max(b.y)).max(0.0);
    let inter = ix * iy;
    let union = a.w * a.h + b.w * b.h - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}

fn nms(mut dets: Vec<PoseDetection>, iou_thr: f32) -> Vec<PoseDetection> {
    dets.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    let mut keep: Vec<PoseDetection> = Vec::new();
    'outer: for d in dets {
        for k in &keep {
            if iou_xywh(&d.bbox, &k.bbox) > iou_thr {
                continue 'outer;
            }
        }
        keep.push(d);
    }
    keep
}
