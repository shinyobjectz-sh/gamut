//! Per-frame heads. Each head is a small MLP that reads DINOv3 patch
//! features and emits a frame-level prediction: face boxes, primary-subject
//! scores, saliency heatmaps, etc.
//!
//! Heads ship as separate ONNX files under `models/heads/<name>.onnx`.
//! That keeps the iteration loop fast — retrain a head, drop the new
//! file, restart the worker — without touching the backbone export.
//!
//! Inference is cheap (MLP over 1024 patches × 384 dims = trivial), so
//! we run all loaded heads serially in `Dino::extract_clip`.

pub mod body;
pub mod face;
pub mod saliency;

use crate::types::{DetectedObject, SaliencyPeak};
use anyhow::Result;
use ndarray::Array3;
use std::{path::PathBuf, sync::Arc};

/// ort 2.0-rc errors don't implement `std::error::Error`, so the bare `?`
/// can't lift them into `anyhow::Result`. This helper rewraps via Display.
pub(crate) fn ort_anyhow(e: ort::Error) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

/// What every head consumes per frame.
pub struct PatchInput<'a> {
    /// Patch features from the backbone, shape (1, N, D).
    pub patches:    &'a Array3<f32>,
    /// Source image dims (post-resize, in DINO input space — i.e. 512×512
    /// for INPUT_SIZE=512). Heads convert patch coords back to this space.
    pub img_w:      u32,
    pub img_h:      u32,
    /// Source clip's native resolution. Final bboxes report in this space.
    pub native_w:   u32,
    pub native_h:   u32,
    pub patch_size: usize,
}

/// What heads emit. Each field is independently optional so a head only
/// populates what it produces. The aggregator merges across all heads.
#[derive(Default)]
pub struct HeadOutput {
    pub objects:       Vec<DetectedObject>,
    pub saliency_peak: Option<SaliencyPeak>,
}

/// What `Heads::run_all` returns to the caller — a flat per-frame summary.
#[derive(Default)]
pub struct AggregatedHeads {
    pub objects:       Vec<DetectedObject>,
    pub saliency_peak: Option<SaliencyPeak>,
}

pub trait Head: Send + Sync {
    fn name(&self) -> &str;
    fn run(&self, input: &PatchInput) -> Result<HeadOutput>;
}

// ---------------------------------------------------------------------------
// Registry — load whatever heads exist in models/heads/, log the rest.
// ---------------------------------------------------------------------------

pub struct Heads {
    inner: Vec<Arc<dyn Head>>,
}

impl Heads {
    pub fn load(models_dir: &str) -> Result<Self> {
        let heads_dir = PathBuf::from(models_dir).join("heads");
        std::fs::create_dir_all(&heads_dir)?;

        let mut inner: Vec<Arc<dyn Head>> = Vec::new();

        load_optional(&heads_dir, "face.onnx",     &mut inner,
                      |p| face::FaceHead::load(p).map(|h| Arc::new(h) as Arc<dyn Head>));
        load_optional(&heads_dir, "body.onnx",     &mut inner,
                      |p| body::BodyHead::load(p).map(|h| Arc::new(h) as Arc<dyn Head>));
        load_optional(&heads_dir, "saliency.onnx", &mut inner,
                      |p| saliency::SaliencyHead::load(p).map(|h| Arc::new(h) as Arc<dyn Head>));

        Ok(Self { inner })
    }

    pub fn run_all(&self, input: &PatchInput) -> AggregatedHeads {
        let mut agg = AggregatedHeads::default();
        for h in &self.inner {
            match h.run(input) {
                Ok(out) => {
                    agg.objects.extend(out.objects);
                    // Saliency peaks are first-write-wins — only one head
                    // currently produces them, so the order is stable.
                    if agg.saliency_peak.is_none() {
                        agg.saliency_peak = out.saliency_peak;
                    }
                }
                Err(e) => tracing::warn!("head {} failed: {e:#}", h.name()),
            }
        }

        // Promote one object to primary subject. Priority: face >
        // person > salient — faces are usually the most informative
        // subject in an editing context. Within a priority class,
        // (confidence × area) picks the most prominent instance.
        // Hysteresis lives in the editor BT.
        if let Some(idx) = pick_primary(&agg.objects) {
            agg.objects[idx].is_primary_subject = true;
        }
        agg
    }

    pub fn is_empty(&self) -> bool { self.inner.is_empty() }
}

fn load_optional<F>(dir: &std::path::Path, file: &str, sink: &mut Vec<Arc<dyn Head>>, build: F)
where
    F: FnOnce(&std::path::Path) -> Result<Arc<dyn Head>>,
{
    let path = dir.join(file);
    if !path.exists() {
        tracing::info!("no head at {} — skipping", path.display());
        return;
    }
    match build(&path) {
        Ok(h)  => { tracing::info!("loaded head: {}", file); sink.push(h); }
        Err(e) => tracing::warn!("head {} present but failed to load: {e:#}", file),
    }
}

fn pick_primary(objs: &[DetectedObject]) -> Option<usize> {
    fn priority(label: &str) -> u8 {
        match label {
            "face"    => 3,
            "person"  => 2,
            "salient" => 1,
            _         => 0,
        }
    }
    objs.iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            priority(&a.label).cmp(&priority(&b.label)).then_with(|| {
                let aa = a.confidence * a.bbox.w * a.bbox.h;
                let bb = b.confidence * b.bbox.w * b.bbox.h;
                aa.partial_cmp(&bb).unwrap_or(std::cmp::Ordering::Equal)
            })
        })
        .map(|(i, _)| i)
}

// ---------------------------------------------------------------------------
// Shared post-processing: heatmap (n_side × n_side) → bboxes
// ---------------------------------------------------------------------------

/// Greedy clustering on a thresholded score grid. Each connected blob of
/// hot patches produces one bbox. Patch coords are scaled back to native
/// pixel space using (native_w/img_w, native_h/img_h).
pub fn heatmap_to_bboxes(
    scores: &[f32],         // length n_side * n_side
    n_side: usize,
    threshold: f32,
    input: &PatchInput,
) -> Vec<(crate::types::Bbox, f32)> {
    let mut visited = vec![false; scores.len()];
    let mut clusters: Vec<Vec<usize>> = Vec::new();

    for start in 0..scores.len() {
        if visited[start] || scores[start] < threshold { continue; }
        // BFS over 4-connected neighbors above threshold.
        let mut queue   = vec![start];
        let mut cluster = Vec::new();
        while let Some(idx) = queue.pop() {
            if visited[idx] { continue; }
            visited[idx] = true;
            if scores[idx] < threshold { continue; }
            cluster.push(idx);
            let (r, c) = (idx / n_side, idx % n_side);
            if r > 0          { queue.push(idx - n_side); }
            if r + 1 < n_side { queue.push(idx + n_side); }
            if c > 0          { queue.push(idx - 1); }
            if c + 1 < n_side { queue.push(idx + 1); }
        }
        if !cluster.is_empty() { clusters.push(cluster); }
    }

    let scale_x = input.native_w as f32 / input.img_w as f32;
    let scale_y = input.native_h as f32 / input.img_h as f32;
    let patch_px = (input.img_w as usize / n_side) as f32;     // assume square

    clusters.into_iter().map(|c| {
        let rows: Vec<usize> = c.iter().map(|i| i / n_side).collect();
        let cols: Vec<usize> = c.iter().map(|i| i % n_side).collect();
        let r_min = *rows.iter().min().unwrap() as f32;
        let r_max = *rows.iter().max().unwrap() as f32 + 1.0;
        let c_min = *cols.iter().min().unwrap() as f32;
        let c_max = *cols.iter().max().unwrap() as f32 + 1.0;

        let x = c_min * patch_px * scale_x;
        let y = r_min * patch_px * scale_y;
        let w = (c_max - c_min) * patch_px * scale_x;
        let h = (r_max - r_min) * patch_px * scale_y;

        let conf: f32 = c.iter().map(|&i| scores[i]).sum::<f32>() / c.len() as f32;
        (crate::types::Bbox { x, y, w, h }, conf)
    }).collect()
}
