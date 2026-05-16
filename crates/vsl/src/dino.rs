//! DINOv3 feature extractor (ONNX Runtime).
//!
//! Loads an ONNX export of DINOv3 ViT-S/16 via `ort`, runs it on sampled
//! video frames, and writes per-patch features to the sled cache. Per-frame
//! object/face/saliency results come from small heads in `training.rs`.
//!
//! Why ort: in-process inference, CoreML acceleration on macOS, no Python.
//! The worker is already a separate process from the Tauri app, so the
//! crash-isolation we'd get from a sidecar is already in place.
//!
//! Frame sampling: 1 frame / 250 ms (configurable). Keyframe-sparse — the
//! BT smoothing in TS handles gaps between samples.

use crate::{
    cache::{self, Cache},
    focus,
    heads::{Heads, PatchInput, ort_anyhow},
    timings::Timings,
    tracking::Tracker,
    types::FrameIndex,
    Config,
};
use anyhow::{anyhow, Context, Result};
use ndarray::Array4;
use ort::execution_providers::ExecutionProviderDispatch;
use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::Tensor;
use std::{path::PathBuf, sync::{Arc, Mutex}};

const PATCH_SIZE:      usize = 16;       // DINOv3 default patch
const INPUT_SIZE:      usize = 512;      // 32 × 16 patches; round number works for v3
const SAMPLE_EVERY_MS: u64   = 250;

// Primary repo + path. If this doesn't resolve we surface a clear error
// pointing the user at tools/export-dino.py to mint their own ONNX file.
const HF_REPO:    &str = "onnx-community/dinov3-vits16-pretrain-lvd1689m-ONNX";
const HF_WEIGHTS: &str = "onnx/model.onnx";

pub struct Dino {
    version:  String,
    backbone: Option<Arc<Backbone>>,
}

struct Backbone {
    session: Mutex<Session>,
}

impl Dino {
    pub async fn load(cfg: &Config) -> Result<Self> {
        let model_dir = PathBuf::from(&cfg.models_dir).join("dinov3");
        std::fs::create_dir_all(&model_dir)?;

        let backbone = match build_backbone(&model_dir, &cfg.hf_token).await {
            Ok(b)  => Some(Arc::new(b)),
            Err(e) => {
                tracing::warn!("DINOv3 backbone unavailable, running in stub mode: {e:#}");
                None
            }
        };

        Ok(Self {
            version: "dinov3-vits16-onnx-v1".into(),
            backbone,
        })
    }

    pub fn version(&self) -> &str { &self.version }

    /// Decode → sample → preprocess → backbone → heads → focus → cache.
    /// Returns the per-frame index AND a timing breakdown.
    pub async fn extract_clip(
        &self,
        source_path: &str,
        cache: &Arc<Cache>,
        heads: &Arc<Heads>,
    ) -> Result<(Vec<FrameIndex>, Timings)> {
        let backbone = self.backbone.as_ref()
            .ok_or_else(|| anyhow!("DINOv3 model not loaded — first-run download failed"))?
            .clone();

        let path    = source_path.to_owned();
        let cache_2 = cache.clone();
        let heads_2 = heads.clone();
        let clip_id = derive_clip_id(&path);
        let version = self.version.clone();

        // ffmpeg + ort are sync. Keep the whole pipeline on a blocking task.
        let result = tokio::task::spawn_blocking(
            move || -> Result<(Vec<FrameIndex>, Timings)> {
                let mut t = Timings::default();
                let total = std::time::Instant::now();

                let mut out      = Vec::new();
                let mut frame_id = 0u32;
                let mut sampler  = FrameSampler::open(&path, SAMPLE_EVERY_MS, Some(INPUT_SIZE as u32))?;
                let mut tracker  = Tracker::new();
                // Frame-level pooled feature from the previous sampled
                // frame — drives the scene-cut score below. None on
                // the first frame; gets replaced each loop turn.
                let mut prev_pooled: Option<Vec<f32>> = None;

                loop {
                    // ── decode ────────────────────────────────────────────
                    let s_opt = {
                        let _g = Timings::time(&mut t.decode_ms);
                        sampler.next_frame()?
                    };
                    let Some(s) = s_opt else { break; };

                    // ── backbone ──────────────────────────────────────────
                    let patches = {
                        let _g = Timings::time(&mut t.backbone_ms);
                        let nchw = preprocess(&s.rgb, INPUT_SIZE)?;
                        backbone.forward(&nchw)?
                    };
                    let bytes = patches_to_bytes(&patches);
                    let hash  = cache::feature_hash(&clip_id, frame_id, "patches", &version);
                    cache_2.put(&hash, &bytes)?;

                    // ── heads ─────────────────────────────────────────────
                    let mut agg = {
                        let _g = Timings::time(&mut t.heads_ms);
                        heads_2.run_all(&PatchInput {
                            patches:    &patches,
                            img_w:      INPUT_SIZE as u32,
                            img_h:      INPUT_SIZE as u32,
                            native_w:   s.native_w,
                            native_h:   s.native_h,
                            patch_size: PATCH_SIZE,
                        })
                    };

                    // ── tracking ──────────────────────────────────────────
                    {
                        let _g = Timings::time(&mut t.tracking_ms);
                        tracker.assign(&mut agg.objects, &patches,
                                       INPUT_SIZE, s.native_w, s.native_h);
                    }

                    // Stamp the cache hash so head training can pull features later.
                    for obj in &mut agg.objects {
                        obj.feature_hash = Some(hash.clone());
                    }
                    let frame_conf = mean_conf(&agg.objects);

                    // ── focus map ─────────────────────────────────────────
                    // Computed on the resized 512×512 RGB so cells are
                    // comparable across frames; planner consumes the grid
                    // in the same coordinate space as DINO patches.
                    const FOCUS_GRID: usize = 8;
                    let focus_cells = {
                        let _g = Timings::time(&mut t.focus_ms);
                        focus::compute_focus_map(
                            &s.rgb, INPUT_SIZE as u32, INPUT_SIZE as u32, FOCUS_GRID,
                        )
                    };

                    // ── scene-cut score ──────────────────────────────────
                    // Pool DINO patches (mean over patch dim) into a
                    // single per-frame embedding. Cosine drop against
                    // the previous frame's pooled feature is a reliable,
                    // semantic shot-cut signal — replaces TransNetV2
                    // for our needs and costs nothing extra.
                    let pooled = pool_patches(&patches);
                    let scene_cut_score = match prev_pooled.as_ref() {
                        Some(prev) => {
                            let cos = cosine_pooled(&pooled, prev);
                            // Map cosine ∈ [-1, 1] → cut score ∈ [0, 1].
                            // Clamp + invert: 1.0 = totally different,
                            // 0.0 = identical. Calibrated against the
                            // tracker's 0.45 sim threshold, so 0.55+
                            // here means "likely cut".
                            Some((1.0 - cos).clamp(0.0, 1.0))
                        }
                        None => None,
                    };
                    prev_pooled = Some(pooled);

                    out.push(FrameIndex {
                        frame_idx:       frame_id,
                        timestamp_ms:    s.timestamp_ms,
                        objects:         agg.objects,
                        text_regions:    vec![],
                        scene_caption:   None,
                        saliency_peak:   agg.saliency_peak,
                        focus_map:       focus_cells,
                        focus_grid:      Some(FOCUS_GRID as u32),
                        depth_grid:      None,
                        flow:            None,
                        scene_cut_score,
                        clip_embedding:  None,
                        aesthetic_score: None,
                        masks:           None,
                        confidence:      frame_conf,
                    });
                    frame_id += 1;
                }

                t.frame_count = out.len() as u32;
                t.total_ms = total.elapsed().as_millis() as u64;
                Ok((out, t))
            }
        ).await.context("frame extraction task panicked")??;

        cache.flush()?;
        Ok(result)
    }
}

// ---------------------------------------------------------------------------
// Backbone — ort session + forward pass
// ---------------------------------------------------------------------------

async fn build_backbone(model_dir: &std::path::Path, hf_token: &str) -> Result<Backbone> {
    // Prefer the fp16-quantized weights when present (~half the size,
    // ~2× faster on CoreML). Fall back to fp32 if the user hasn't run
    // tools/quantize_dino_fp16.py yet. Set DINO_DISABLE_FP16=1 to force
    // fp32 — useful if a regression is suspected and you want to A/B.
    let fp16_path = model_dir.join("model_fp16.onnx");
    let fp32_path = model_dir.join("model.onnx");
    let allow_fp16 = std::env::var("DINO_DISABLE_FP16").as_deref() != Ok("1");
    let weights_path = if allow_fp16 && fp16_path.exists() {
        tracing::info!("DINO using fp16 weights");
        fp16_path
    } else {
        fp32_path
    };
    if !weights_path.exists() {
        download_weights(model_dir, hf_token).await
            .context("downloading DINOv3 ONNX weights")?;
    }
    // ort needs an absolute path so its external-data resolver can find
    // sibling `.data` files; relative paths break with "model_path must
    // not be empty" inside ONNX Runtime.
    let weights_path = std::fs::canonicalize(&weights_path)
        .map_err(|e| anyhow!("canonicalize {}: {e}", weights_path.display()))?;

    let providers = pick_providers();
    let session = Session::builder().map_err(ort_anyhow)?
        .with_execution_providers(providers).map_err(ort_anyhow)?
        .with_optimization_level(GraphOptimizationLevel::Level3).map_err(ort_anyhow)?
        .with_intra_threads(num_cpus_for_inference()).map_err(ort_anyhow)?
        .commit_from_file(&weights_path)
        .map_err(|e| anyhow!("loading {}: {e}", weights_path.display()))?;

    Ok(Backbone { session: Mutex::new(session) })
}

fn pick_providers() -> Vec<ExecutionProviderDispatch> {
    let mut v: Vec<ExecutionProviderDispatch> = Vec::new();
    #[cfg(feature = "coreml")]
    {
        use ort::execution_providers::CoreMLExecutionProvider;
        v.push(CoreMLExecutionProvider::default().build());
    }
    #[cfg(feature = "cuda")]
    {
        use ort::execution_providers::CUDAExecutionProvider;
        v.push(CUDAExecutionProvider::default().build());
    }
    use ort::execution_providers::CPUExecutionProvider;
    v.push(CPUExecutionProvider::default().build());
    v
}

fn num_cpus_for_inference() -> usize {
    // Leave one core for ffmpeg + the rest of the worker.
    std::thread::available_parallelism().map(|n| n.get().saturating_sub(1).max(1)).unwrap_or(2)
}

async fn download_weights(model_dir: &std::path::Path, hf_token: &str) -> Result<()> {
    if hf_token.is_empty() {
        return Err(anyhow!("HF_TOKEN not set; cannot download DINOv3"));
    }
    let api = hf_hub::api::tokio::ApiBuilder::new()
        .with_token(Some(hf_token.to_string()))
        .build()?;
    let repo = api.model(HF_REPO.to_string());
    let cached = repo.get(HF_WEIGHTS).await
        .map_err(|e| anyhow!(
            "couldn't fetch {HF_REPO}/{HF_WEIGHTS}: {e}\n\
             If the repo is gone or stale, run `python tools/export-dino.py` \
             to mint your own ONNX from facebook/dinov3-vits16."
        ))?;
    let target = model_dir.join("model.onnx");
    std::fs::copy(&cached, &target)?;
    tracing::info!("DINOv3 ONNX downloaded → {}", target.display());
    Ok(())
}

impl Backbone {
    /// Run the backbone over a single (1, 3, H, W) image tensor and return
    /// just the patch tokens — the CLS token at index 0 gets sliced off.
    /// Output shape: (B, N, D). Heads reshape to a 2D patch grid as needed.
    fn forward(&self, x: &Array4<f32>) -> Result<ndarray::Array3<f32>> {
        let input = Tensor::from_array(x.clone()).map_err(ort_anyhow)?;
        let mut session = self.session.lock()
            .map_err(|_| anyhow!("dino session mutex poisoned"))?;
        let outputs = session
            .run(ort::inputs!["pixel_values" => input])
            .map_err(ort_anyhow)?;

        // DINOv3 ONNX exports name the patch+CLS sequence "last_hidden_state"
        // with shape (B, N+1, D). Drop the CLS token.
        let last = outputs
            .get("last_hidden_state")
            .ok_or_else(|| anyhow!("ONNX model missing 'last_hidden_state' output; \
                                    check tools/export-dino.py output names"))?;
        let (shape, data) = last.try_extract_tensor::<f32>().map_err(ort_anyhow)?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        if dims.len() != 3 {
            return Err(anyhow!("expected (B, N+1, D), got {dims:?}"));
        }
        let (b, ntotal, d) = (dims[0], dims[1], dims[2]);
        // DINOv3 prepends CLS + register tokens. Take the trailing
        // n_patches tokens where n_patches = (INPUT_SIZE/PATCH_SIZE)^2.
        // This stays correct across DINOv2/v3/v4 register-token configs.
        let n_side    = INPUT_SIZE / PATCH_SIZE;
        let n_patches = n_side * n_side;
        if ntotal < n_patches {
            return Err(anyhow!(
                "model returned {ntotal} tokens but expected ≥ {n_patches} patches"));
        }
        let arr3 = ndarray::Array3::from_shape_vec((b, ntotal, d), data.to_vec())
            .map_err(|e| anyhow!("reshape failed: {e}"))?;
        let start = ntotal - n_patches;
        Ok(arr3.slice(ndarray::s![.., start.., ..]).to_owned())
    }
}

/// Pool a (B, N, D) patch tensor into a (D,) frame embedding by mean
/// over patches. Used for scene-cut detection — cosine similarity
/// across consecutive pooled embeddings is a strong shot-boundary
/// signal at zero added inference cost.
fn pool_patches(p: &ndarray::Array3<f32>) -> Vec<f32> {
    let dims = p.shape();
    let (b, n, d) = (dims[0], dims[1], dims[2]);
    debug_assert_eq!(b, 1, "pool_patches expects single-frame batch");
    let mut out = vec![0.0f32; d];
    for ni in 0..n {
        for di in 0..d {
            out[di] += p[(0, ni, di)];
        }
    }
    let inv = 1.0 / n as f32;
    for v in out.iter_mut() { *v *= inv; }
    out
}

fn cosine_pooled(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na  += a[i] * a[i];
        nb  += b[i] * b[i];
    }
    let den = (na.sqrt() * nb.sqrt()).max(1e-8);
    (dot / den).clamp(-1.0, 1.0)
}

fn patches_to_bytes(p: &ndarray::Array3<f32>) -> Vec<u8> {
    // Standard layout is C-contiguous; bytemuck-cast the underlying slice.
    let std = p.as_standard_layout();
    let slice = std.as_slice().expect("standard-layout array always has a slice");
    bytemuck::cast_slice(slice).to_vec()
}

// ---------------------------------------------------------------------------
// Preprocessing — already-resized RGB24 packed → NCHW normalized ndarray.
// ffmpeg hands us INPUT_SIZE × INPUT_SIZE RGB directly, so no resize needed.
// ---------------------------------------------------------------------------

fn preprocess(rgb: &[u8], size: usize) -> Result<Array4<f32>> {
    let expected = size * size * 3;
    if rgb.len() != expected {
        return Err(anyhow!("rgb buffer is {} bytes, expected {}", rgb.len(), expected));
    }

    let mean = [0.485f32, 0.456, 0.406];
    let std  = [0.229f32, 0.224, 0.225];

    let mut arr = Array4::<f32>::zeros((1, 3, size, size));
    for y in 0..size {
        for x in 0..size {
            let i = (y * size + x) * 3;
            for c in 0..3 {
                let v = rgb[i + c] as f32 / 255.0;
                arr[[0, c, y, x]] = (v - mean[c]) / std[c];
            }
        }
    }
    Ok(arr)
}

// Frame sampler lives in `sampler.rs`. We bring it in under the original
// names so the rest of this file doesn't churn.
use crate::sampler::Sampler as FrameSampler;

// `probe_clip` lives in `sampler.rs` now; re-export under its old name so
// `server.rs` doesn't need to change.
pub use crate::sampler::{ClipDims, probe as probe_clip};

// ---------------------------------------------------------------------------

fn derive_clip_id(path: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(path.as_bytes());
    hex::encode(h.finalize())
}

fn mean_conf(objs: &[crate::types::DetectedObject]) -> f32 {
    if objs.is_empty() { return 0.0; }
    objs.iter().map(|o| o.confidence).sum::<f32>() / objs.len() as f32
}
