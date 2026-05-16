//! Temporal tracking — assigns stable `tracking_id` values across frames.
//!
//! Two-stage matcher:
//!   1. DINO feature similarity (cosine, threshold ≥ 0.55) — robust to
//!      motion and brief occlusion since the embedding describes the
//!      subject, not its position.
//!   2. IoU fallback (≥ 0.30) — kicks in when feature pooling is ambiguous
//!      (very small bboxes, edge cases at frame boundaries).
//!
//! Per-object embeddings are mean-pooled DINO patch features over the
//! patches that overlap the object's bbox. Patches are (1, N, D) where
//! N = (img_size / patch_size)². Bboxes are in source-pixel space, so
//! we scale them to patch-grid coordinates first.

use crate::types::{Bbox, DetectedObject};
use ndarray::Array3;

const FEATURE_THRESHOLD: f32 = 0.45;
const IOU_THRESHOLD:     f32 = 0.30;
/// Tracks linger this many frames after their last sighting so a subject
/// that disappears for a frame (head turn, brief occlusion) reconnects
/// to the same ID when it reappears.
const STALE_FRAMES:      u32 = 8;

pub struct Tracker {
    next_id: u64,
    /// Recent tracks. Entries persist for up to STALE_FRAMES even when
    /// not matched in the current frame.
    prev:    Vec<TrackedRef>,
}

struct TrackedRef {
    obj:        DetectedObject,
    embed:      Vec<f32>,
    /// 0 if matched this frame, increments when the track is missed.
    stale_for:  u32,
}

impl Tracker {
    pub fn new() -> Self {
        Self { next_id: 0, prev: Vec::new() }
    }

    /// Assign tracking_ids using DINO feature similarity first, IoU
    /// fallback second. Pass the same `patches` tensor used by heads.
    pub fn assign(
        &mut self,
        objects: &mut Vec<DetectedObject>,
        patches: &Array3<f32>,
        img_size: usize,
        native_w: u32,
        native_h: u32,
    ) {
        let dims = patches.shape();
        if dims.len() != 3 {
            // Should never happen — patches is always (1, N, D).
            self.assign_iou_only(objects);
            return;
        }
        let n_side = (dims[1] as f64).sqrt() as usize;
        if n_side == 0 || n_side * n_side != dims[1] {
            self.assign_iou_only(objects);
            return;
        }

        let curr_embeds: Vec<Vec<f32>> = objects.iter()
            .map(|obj| pool_bbox_embedding(patches, &obj.bbox, n_side, img_size, native_w, native_h))
            .collect();

        let mut prev_claimed = vec![false; self.prev.len()];

        for (i, obj) in objects.iter_mut().enumerate() {
            let curr_embed = &curr_embeds[i];

            // 1. Try feature-similarity match. Only consider candidates
            //    with the same label — different label = different
            //    semantic class = different track.
            let mut best_idx: Option<usize> = None;
            let mut best_sim = FEATURE_THRESHOLD;
            if !curr_embed.is_empty() {
                for (pi, p) in self.prev.iter().enumerate() {
                    if prev_claimed[pi] { continue; }
                    if p.obj.label != obj.label { continue; }
                    if p.embed.is_empty() { continue; }
                    let sim = cosine(&p.embed, curr_embed);
                    if sim > best_sim {
                        best_sim = sim;
                        best_idx = Some(pi);
                    }
                }
            }

            // 2. IoU fallback when feature match was inconclusive.
            if best_idx.is_none() {
                let mut best_iou = IOU_THRESHOLD;
                for (pi, p) in self.prev.iter().enumerate() {
                    if prev_claimed[pi] { continue; }
                    if p.obj.label != obj.label { continue; }
                    let iou = bbox_iou(&obj.bbox, &p.obj.bbox);
                    if iou > best_iou {
                        best_iou = iou;
                        best_idx = Some(pi);
                    }
                }
            }

            if let Some(pi) = best_idx {
                prev_claimed[pi] = true;
                obj.tracking_id = self.prev[pi].obj.tracking_id.clone();
            } else {
                obj.tracking_id = format!("t{}", self.next_id);
                self.next_id += 1;
            }
        }

        // Build the new prev. Matched current-frame objects refresh
        // stale_for=0; unclaimed previous tracks age by 1 and keep
        // their embeddings until they exceed STALE_FRAMES. Then new
        // current-frame objects (no match) are appended fresh.
        let mut new_prev: Vec<TrackedRef> = Vec::with_capacity(objects.len() + self.prev.len());
        for (i, o) in objects.iter().enumerate() {
            new_prev.push(TrackedRef {
                obj:       o.clone(),
                embed:     curr_embeds[i].clone(),
                stale_for: 0,
            });
        }
        for (pi, claimed) in prev_claimed.iter().enumerate() {
            if *claimed { continue; }
            let p = &self.prev[pi];
            if p.stale_for + 1 < STALE_FRAMES {
                new_prev.push(TrackedRef {
                    obj:       p.obj.clone(),
                    embed:     p.embed.clone(),
                    stale_for: p.stale_for + 1,
                });
            }
        }
        self.prev = new_prev;
    }

    /// Degraded path used when patches are malformed or unavailable.
    fn assign_iou_only(&mut self, objects: &mut Vec<DetectedObject>) {
        let mut prev_claimed = vec![false; self.prev.len()];
        for obj in objects.iter_mut() {
            let mut best:    Option<usize> = None;
            let mut best_iou: f32           = IOU_THRESHOLD;
            for (i, p) in self.prev.iter().enumerate() {
                if prev_claimed[i] || p.obj.label != obj.label { continue; }
                let iou = bbox_iou(&obj.bbox, &p.obj.bbox);
                if iou > best_iou { best_iou = iou; best = Some(i); }
            }
            if let Some(i) = best {
                prev_claimed[i] = true;
                obj.tracking_id = self.prev[i].obj.tracking_id.clone();
            } else {
                obj.tracking_id = format!("t{}", self.next_id);
                self.next_id += 1;
            }
        }
        let mut new_prev: Vec<TrackedRef> = objects.iter().map(|o| TrackedRef {
            obj:       o.clone(),
            embed:     Vec::new(),
            stale_for: 0,
        }).collect();
        for (pi, claimed) in prev_claimed.iter().enumerate() {
            if *claimed { continue; }
            let p = &self.prev[pi];
            if p.stale_for + 1 < STALE_FRAMES {
                new_prev.push(TrackedRef {
                    obj:       p.obj.clone(),
                    embed:     p.embed.clone(),
                    stale_for: p.stale_for + 1,
                });
            }
        }
        self.prev = new_prev;
    }
}

/// Pool DINO patch features over patches whose receptive field overlaps
/// the bbox. Bbox is in source-pixel space; we scale it to the 0..n_side
/// patch grid via the source resolution.
fn pool_bbox_embedding(
    patches:  &Array3<f32>,
    bbox:     &Bbox,
    n_side:   usize,
    _img_size: usize,
    native_w: u32,
    native_h: u32,
) -> Vec<f32> {
    if native_w == 0 || native_h == 0 { return Vec::new(); }
    let cell_w = native_w as f32 / n_side as f32;
    let cell_h = native_h as f32 / n_side as f32;
    let c0 = ((bbox.x / cell_w).floor() as i32).max(0).min(n_side as i32 - 1) as usize;
    let r0 = ((bbox.y / cell_h).floor() as i32).max(0).min(n_side as i32 - 1) as usize;
    let c1 = (((bbox.x + bbox.w) / cell_w).ceil() as i32).max(0).min(n_side as i32) as usize;
    let r1 = (((bbox.y + bbox.h) / cell_h).ceil() as i32).max(0).min(n_side as i32) as usize;
    if c1 <= c0 || r1 <= r0 { return Vec::new(); }

    let d = patches.shape()[2];
    let mut acc = vec![0.0f32; d];
    let mut n = 0u32;
    for r in r0..r1 {
        for c in c0..c1 {
            let patch_idx = r * n_side + c;
            for k in 0..d {
                acc[k] += patches[[0, patch_idx, k]];
            }
            n += 1;
        }
    }
    if n == 0 { return Vec::new(); }
    let inv = 1.0 / n as f32;
    for v in acc.iter_mut() { *v *= inv; }
    // L2-normalize so cosine sim is just a dot product.
    let norm = acc.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
    for v in acc.iter_mut() { *v /= norm; }
    acc
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() { return 0.0; }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>()
}

fn bbox_iou(a: &Bbox, b: &Bbox) -> f32 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    if x1 <= x0 || y1 <= y0 { return 0.0; }
    let inter = (x1 - x0) * (y1 - y0);
    let union = a.w * a.h + b.w * b.h - inter;
    if union <= 0.0 { 0.0 } else { inter / union }
}
