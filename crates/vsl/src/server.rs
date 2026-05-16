//! Axum HTTP server. Mirrors the surface in `extraction.ts` on the editor
//! side. All write paths are guarded by the shared-secret header.
//!
//! Job model: extraction is async. POST /extract accepts the job and
//! returns a jobId immediately; the actual DINO + audio passes run on a
//! tokio task. Progress is streamed back to Convex via the callbacks in
//! `videoReframeHttp.ts`.

use crate::{
    Config,
    audio::AudioRunner,
    cache::Cache,
    convex_client::{ClipMeta, ConvexClient},
    dino::{Dino, probe_clip},
    heads::Heads,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct AppState {
    pub cfg:    Config,
    pub cache:  Arc<Cache>,
    pub dino:   Arc<Dino>,
    pub audio:  Arc<AudioRunner>,
    pub heads:  Arc<Heads>,
    pub convex: Arc<ConvexClient>,
    /// Optional — None when OCR models couldn't load on startup. The
    /// per-job OCR step skips with a warning when missing.
    pub ocr:      Option<Arc<crate::ocr::OcrPipeline>>,
    /// Optional — None when ArcFace ONNX is missing. Per-job
    /// `face_rec` flag still respected when present.
    pub face_rec: Option<Arc<crate::face_rec::FaceRecPipeline>>,
    /// Optional — None when YOLOv8-pose ONNX is missing.
    pub pose:     Option<Arc<crate::pose::PosePipeline>>,
    /// Optional — None when DepthAnythingV2 ONNX is missing.
    pub depth:    Option<Arc<crate::depth::DepthPipeline>>,
    /// Optional — None when CLIP-B/32 ONNX is missing.
    pub clip:     Option<Arc<crate::clip::ClipImageEncoder>>,
    /// Optional — None when CLIP text encoder ONNX is missing.
    pub clip_text: Option<Arc<crate::clip::ClipTextEncoder>>,
    /// Optional — None when CLIP-L/14 + aesthetic head missing.
    pub aesthetic: Option<Arc<crate::aesthetic::AestheticPipeline>>,
    /// Optional — None when AST ONNX missing.
    pub audio_classify: Option<Arc<crate::audio_classify::AudioClassifyPipeline>>,
    /// Optional — None when SAM3 ONNX is missing or fails to open.
    /// Falls back to the Python sidecar when the segmentation flag is
    /// set on a request and this is None.
    pub sam3:     Option<Arc<crate::sam3::Sam3Pipeline>>,
}

#[derive(Default)]
pub struct JobRegistry {
    pub jobs: Mutex<HashMap<String, JobStatus>>,
}

#[derive(Clone, Serialize)]
pub struct JobStatus {
    pub clip_id:  String,
    pub progress: f32,
    pub state:    String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractRequest {
    pub clip_id:      String,
    pub source_path:  String,
    pub features:     bool,
    pub audio:        bool,
    pub heads:        bool,
    /// PaddleOCR text detection on each sampled frame.
    #[serde(default)] pub ocr:          bool,
    /// ArcFace 512-d face embeddings on detected face objects.
    #[serde(default)] pub face_rec:     bool,
    /// YOLOv8-pose 17-COCO keypoints attached to person/face objects.
    #[serde(default)] pub pose:         bool,
    /// DepthAnythingV2 16×16 relative-depth grid per frame.
    #[serde(default)] pub depth:        bool,
    /// CLIP-B/32 per-frame image embedding (512-d, L2-normalized).
    /// Cheap and unlocks auto-thumbnails / search / B-roll without
    /// re-running CLIP on demand. Reasonable default.
    #[serde(default)] pub clip:         bool,
    /// LAION-Aesthetics per-frame score via CLIP-L/14 + MLP head.
    /// Heavier (separate L/14 encoder); enable when ranking matters.
    #[serde(default)] pub aesthetic:    bool,
    /// Pure-Rust audio descriptors (RMS, ZCR, spectral, onsets, tempo).
    /// Free, no model.
    #[serde(default)] pub audio_signals: bool,
    /// AST audio classification → top AudioSet labels.
    #[serde(default)] pub audio_classify: bool,
    /// Pure-Rust optical-flow summary against the previous sampled
    /// frame (camera ego-motion + global scene motion).
    #[serde(default)] pub flow:         bool,
    /// Head-pose proxy from pose keypoints (yaw/pitch/roll). Auto-
    /// enabled when pose=true, but can be toggled independently.
    #[serde(default)] pub gaze:         bool,
    /// SAM3 instance segmentation. Sparser sampling because it's expensive.
    #[serde(default)] pub segmentation: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractResponse {
    pub accepted:    bool,
    pub job_id:      String,
    pub estimate_ms: u64,
}

pub async fn serve(state: AppState) -> anyhow::Result<()> {
    let registry = Arc::new(JobRegistry::default());
    let app = Router::new()
        .route("/health",                      get(health))
        .route("/extract",                     post(extract))
        .route("/extract/:job_id/cancel",      post(cancel))
        .route("/jobs/:job_id",                get(job_status))
        .route("/embed_text",                  post(embed_text))
        .with_state((state.clone(), registry));

    let listener = tokio::net::TcpListener::bind(&state.cfg.bind_addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Text embedding endpoint — encodes a query in CLIP-B/32 text space
// (same 512-d space as the per-frame `clipEmbedding`). Caller does
// cosine similarity in Convex against stored frame embeddings to do
// zero-shot search.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmbedTextRequest { text: String }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmbedTextResponse { embedding: Vec<f32>, dim: usize }

async fn embed_text(
    State((state, _registry)): State<(AppState, Arc<JobRegistry>)>,
    headers: HeaderMap,
    Json(req): Json<EmbedTextRequest>,
) -> Result<Json<EmbedTextResponse>, StatusCode> {
    require_worker(&headers, &state.cfg.worker_secret)?;
    let encoder = state.clip_text.as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let trimmed = req.text.trim();
    if trimmed.is_empty() { return Err(StatusCode::BAD_REQUEST); }
    let embedding = encoder.encode(trimmed)
        .map_err(|e| { tracing::warn!("embed_text failed: {e:#}"); StatusCode::INTERNAL_SERVER_ERROR })?;
    let dim = embedding.len();
    Ok(Json(EmbedTextResponse { embedding, dim }))
}

// ---------------------------------------------------------------------------
// Auth guard
// ---------------------------------------------------------------------------

fn require_worker(headers: &HeaderMap, expected: &str) -> Result<(), StatusCode> {
    let got = headers.get("x-reframe-worker-secret")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if got == expected { Ok(()) } else { Err(StatusCode::UNAUTHORIZED) }
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

pub async fn submit_extraction(
    state: AppState,
    registry: Arc<JobRegistry>,
    req: ExtractRequest,
) -> anyhow::Result<ExtractResponse> {
    let job_id = format!("job_{}", uuid_like());
    {
        let mut jobs = registry.jobs.lock().await;
        jobs.insert(job_id.clone(), JobStatus {
            clip_id:  req.clip_id.clone(),
            progress: 0.0,
            state:    "queued".into(),
        });
    }

    // Spawn the actual extraction. Stays on the current tokio runtime;
    // updates Convex via callbacks (see videoReframeHttp.ts).
    let st = state.clone();
    let reg = registry.clone();
    let jid = job_id.clone();
    tokio::spawn(async move {
        if let Err(e) = run_job(st, reg, jid, req).await {
            tracing::error!("extraction failed: {e:#}");
        }
    });

    Ok(ExtractResponse {
        accepted:    true,
        job_id,
        estimate_ms: 30_000,    // TODO: estimate from clip length
    })
}

pub async fn cancel_job(registry: Arc<JobRegistry>, job_id: &str) -> bool {
    let mut jobs = registry.jobs.lock().await;
    if let Some(j) = jobs.get_mut(job_id) {
        j.state = "cancelled".into();
        true
    } else {
        false
    }
}

async fn extract(
    State((state, registry)): State<(AppState, Arc<JobRegistry>)>,
    headers: HeaderMap,
    Json(req): Json<ExtractRequest>,
) -> Result<Json<ExtractResponse>, StatusCode> {
    require_worker(&headers, &state.cfg.worker_secret)?;
    submit_extraction(state, registry, req)
        .await
        .map(Json)
        .map_err(|e| {
            tracing::warn!("extract submit failed: {e:#}");
            StatusCode::INTERNAL_SERVER_ERROR
        })
}

async fn cancel(
    State((state, registry)): State<(AppState, Arc<JobRegistry>)>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    require_worker(&headers, &state.cfg.worker_secret)?;
    cancel_job(registry, &job_id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn job_status(
    State((state, registry)): State<(AppState, Arc<JobRegistry>)>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Result<Json<JobStatus>, StatusCode> {
    require_worker(&headers, &state.cfg.worker_secret)?;
    let jobs = registry.jobs.lock().await;
    jobs.get(&job_id).cloned().map(Json).ok_or(StatusCode::NOT_FOUND)
}

// ---------------------------------------------------------------------------
// Job runner (stub — wires together dino.rs + audio.rs and ships to Convex)
// ---------------------------------------------------------------------------

async fn run_job(
    state: AppState,
    registry: Arc<JobRegistry>,
    job_id: String,
    req: ExtractRequest,
) -> anyhow::Result<()> {
    update(&registry, &job_id, 0.05, "indexing").await;

    // Probe metadata once and ship it on the first progress ping so the
    // Convex clip row has sourcePath / dims / fps / duration filled in
    // even if the editor never calls registerClip (worker-only flow).
    let meta = probe_clip(&req.source_path).ok().map(|d| ClipMeta {
        source_path: req.source_path.clone(),
        width:       d.width,
        height:      d.height,
        fps:         d.fps,
        duration_ms: d.duration_ms,
    });
    state.convex.progress(&req.clip_id, 0.05, Some("indexing"),
                          None, None, meta.as_ref(), None).await;

    let mut mean_conf: f32 = 0.0;

    let mut timings = crate::timings::Timings::default();
    if let Some(d) = meta.as_ref() { timings.probe_ms = 0; let _ = d; }

    if req.features {
        let (mut frames, mut t_extract) = state.dino
            .extract_clip(&req.source_path, &state.cache, &state.heads)
            .await
            .inspect_err(|e| {
                let msg = format!("{e:#}");
                let convex = state.convex.clone();
                let cid    = req.clip_id.clone();
                tokio::spawn(async move {
                    convex.progress(&cid, 0.0, Some("failed"), None, Some(&msg), None, None).await;
                });
            })?;

        if !frames.is_empty() {
            mean_conf = frames.iter().map(|f| f.confidence).sum::<f32>() / frames.len() as f32;
        }

        // ── OCR (ort/Rust, no Python at runtime) ─────────────────────────
        // Same sample interval as DINO. Native resolution sampler so
        // text stays readable. Failure is non-fatal.
        if req.ocr {
            if let Some(ocr) = state.ocr.clone() {
                update(&registry, &job_id, 0.45, "indexing").await;
                let ocr_t0 = std::time::Instant::now();
                let video = req.source_path.clone();
                let mut frames_for_ocr = std::mem::take(&mut frames);
                let result = tokio::task::spawn_blocking(move || {
                    let outcome = crate::ocr::run_ocr_native(&ocr, &video, 250, &mut frames_for_ocr);
                    (outcome, frames_for_ocr)
                }).await;
                match result {
                    Ok((Ok(()),  fs)) => { frames = fs; }
                    Ok((Err(e), fs)) => { frames = fs; tracing::warn!("OCR stage failed (continuing): {e:#}"); }
                    Err(e)            => { tracing::warn!("OCR task panicked (continuing): {e:#}"); }
                }
                t_extract.ocr_ms = ocr_t0.elapsed().as_millis() as u64;
            } else {
                tracing::warn!("OCR requested but pipeline didn't load — skipping");
            }
        }

        // ── flow ────────────────────────────────────────────────────────
        // Pure-Rust block-matching against the previous sampled frame.
        // No model, no ort, runs on the CPU thread pool.
        if req.flow {
            update(&registry, &job_id, 0.42, "indexing").await;
            let f_t0 = std::time::Instant::now();
            let video = req.source_path.clone();
            let mut frames_for_f = std::mem::take(&mut frames);
            let result = tokio::task::spawn_blocking(move || {
                let outcome = crate::flow::run_flow_native(&video, 250, &mut frames_for_f);
                (outcome, frames_for_f)
            }).await;
            match result {
                Ok((Ok(()),  fs)) => { frames = fs; }
                Ok((Err(e), fs)) => { frames = fs; tracing::warn!("flow stage failed (continuing): {e:#}"); }
                Err(e)            => { tracing::warn!("flow task panicked (continuing): {e:#}"); }
            }
            t_extract.flow_ms = f_t0.elapsed().as_millis() as u64;
        }

        // ── depth ───────────────────────────────────────────────────────
        // 500 ms cadence (sparser than DINO) — depth changes slowly
        // and the model is the heaviest specialist on CoreML.
        if req.depth {
            if let Some(depth) = state.depth.clone() {
                update(&registry, &job_id, 0.44, "indexing").await;
                let d_t0 = std::time::Instant::now();
                let video = req.source_path.clone();
                let mut frames_for_d = std::mem::take(&mut frames);
                let result = tokio::task::spawn_blocking(move || {
                    let outcome = crate::depth::run_depth_native(&depth, &video, 500, &mut frames_for_d);
                    (outcome, frames_for_d)
                }).await;
                match result {
                    Ok((Ok(()),  fs)) => { frames = fs; }
                    Ok((Err(e), fs)) => { frames = fs; tracing::warn!("depth stage failed (continuing): {e:#}"); }
                    Err(e)            => { tracing::warn!("depth task panicked (continuing): {e:#}"); }
                }
                t_extract.depth_ms = d_t0.elapsed().as_millis() as u64;
            } else {
                tracing::warn!("depth requested but pipeline didn't load — skipping");
            }
        }

        // ── CLIP B/32 ───────────────────────────────────────────────────
        // 512-d image embedding per frame. Cheap, foundation for
        // multiple consumers (auto-thumbnails, B-roll match, search).
        if req.clip {
            if let Some(clip) = state.clip.clone() {
                let c_t0 = std::time::Instant::now();
                let video = req.source_path.clone();
                let mut frames_for_c = std::mem::take(&mut frames);
                let result = tokio::task::spawn_blocking(move || {
                    let outcome = crate::clip::run_clip_native(&clip, &video, 250, &mut frames_for_c);
                    (outcome, frames_for_c)
                }).await;
                match result {
                    Ok((Ok(()),  fs)) => { frames = fs; }
                    Ok((Err(e), fs)) => { frames = fs; tracing::warn!("CLIP stage failed: {e:#}"); }
                    Err(e)            => { tracing::warn!("CLIP task panicked: {e:#}"); }
                }
                t_extract.clip_ms = c_t0.elapsed().as_millis() as u64;
            } else {
                tracing::warn!("clip requested but pipeline didn't load");
            }
        }

        // ── aesthetic ───────────────────────────────────────────────────
        // CLIP-L/14 + MLP per frame. Heavier than CLIP-B/32 but worth
        // running per-frame when downstream ranking matters (auto-
        // thumbnails picks the argmax; planner can reject low scores).
        if req.aesthetic {
            if let Some(ae) = state.aesthetic.clone() {
                let a_t0 = std::time::Instant::now();
                let video = req.source_path.clone();
                let mut frames_for_a = std::mem::take(&mut frames);
                let result = tokio::task::spawn_blocking(move || {
                    let outcome = crate::aesthetic::run_aesthetic_native(
                        &ae, &video, 250, &mut frames_for_a,
                    );
                    (outcome, frames_for_a)
                }).await;
                match result {
                    Ok((Ok(()),  fs)) => { frames = fs; }
                    Ok((Err(e), fs)) => { frames = fs; tracing::warn!("aesthetic stage failed: {e:#}"); }
                    Err(e)            => { tracing::warn!("aesthetic task panicked: {e:#}"); }
                }
                t_extract.aesthetic_ms = a_t0.elapsed().as_millis() as u64;
            } else {
                tracing::warn!("aesthetic requested but pipeline didn't load");
            }
        }

        // ── pose ────────────────────────────────────────────────────────
        // Run before face_rec so keypoints can later inform alignment
        // (head-tilt → better-aligned face crop). For now they don't,
        // but the order keeps the option open.
        if req.pose {
            if let Some(pose) = state.pose.clone() {
                update(&registry, &job_id, 0.46, "indexing").await;
                let p_t0 = std::time::Instant::now();
                let video = req.source_path.clone();
                let mut frames_for_p = std::mem::take(&mut frames);
                let result = tokio::task::spawn_blocking(move || {
                    let outcome = crate::pose::run_pose_native(&pose, &video, 250, &mut frames_for_p);
                    (outcome, frames_for_p)
                }).await;
                match result {
                    Ok((Ok(()),  fs)) => { frames = fs; }
                    Ok((Err(e), fs)) => { frames = fs; tracing::warn!("pose stage failed (continuing): {e:#}"); }
                    Err(e)            => { tracing::warn!("pose task panicked (continuing): {e:#}"); }
                }
                t_extract.pose_ms = p_t0.elapsed().as_millis() as u64;
            } else {
                tracing::warn!("pose requested but pipeline didn't load — skipping");
            }
        }

        // ── gaze ────────────────────────────────────────────────────────
        // Pure-CPU derivation from pose keypoints; runs after the pose
        // stage. Auto-enabled whenever pose ran so consumers don't
        // have to remember a second flag.
        if req.gaze || req.pose {
            let g_t0 = std::time::Instant::now();
            crate::gaze::run_gaze_inline(&mut frames);
            t_extract.gaze_ms = g_t0.elapsed().as_millis() as u64;
        }

        // ── face_rec ────────────────────────────────────────────────────
        // Runs after the heads stage so face bboxes already exist on
        // frame.objects. Native-resolution sampler so face crops keep
        // enough pixels for ArcFace's 112² input.
        if req.face_rec {
            if let Some(face_rec) = state.face_rec.clone() {
                update(&registry, &job_id, 0.48, "indexing").await;
                let fr_t0 = std::time::Instant::now();
                let video = req.source_path.clone();
                let mut frames_for_fr = std::mem::take(&mut frames);
                let result = tokio::task::spawn_blocking(move || {
                    let outcome = crate::face_rec::run_face_rec_native(
                        &face_rec, &video, 250, &mut frames_for_fr,
                    );
                    (outcome, frames_for_fr)
                }).await;
                match result {
                    Ok((Ok(()),  fs)) => { frames = fs; }
                    Ok((Err(e), fs)) => { frames = fs; tracing::warn!("face_rec stage failed (continuing): {e:#}"); }
                    Err(e)            => { tracing::warn!("face_rec task panicked (continuing): {e:#}"); }
                }
                t_extract.face_rec_ms = fr_t0.elapsed().as_millis() as u64;
            } else {
                tracing::warn!("face_rec requested but pipeline didn't load — skipping");
            }
        }

        // ── SAM3 ─────────────────────────────────────────────────────────
        // Sparser cadence (1000 ms) because each frame is heavy. Native
        // ort path with CoreML acceleration is preferred; falls back to
        // the Python sidecar only if the ONNX didn't load on startup.
        if req.segmentation {
            update(&registry, &job_id, 0.50, "indexing").await;
            let seg_t0 = std::time::Instant::now();
            let video = req.source_path.clone();
            let mut frames_for_seg = std::mem::take(&mut frames);

            let result = if let Some(sam3) = state.sam3.clone() {
                tokio::task::spawn_blocking(move || {
                    let outcome = crate::sam3::run_sam3_native(&sam3, &video, 1000, &mut frames_for_seg);
                    (outcome, frames_for_seg)
                }).await
            } else {
                let py = state.cfg.python.clone();
                tokio::task::spawn_blocking(move || {
                    let outcome = crate::analysis::run_sam3(&video, 1000, &mut frames_for_seg, &py);
                    (outcome, frames_for_seg)
                }).await
            };

            match result {
                Ok((Ok(()),  fs)) => { frames = fs; }
                Ok((Err(e), fs)) => { frames = fs; tracing::warn!("SAM3 stage failed (continuing): {e:#}"); }
                Err(e)            => { tracing::warn!("SAM3 task panicked (continuing): {e:#}"); }
            }
            t_extract.segmentation_ms = seg_t0.elapsed().as_millis() as u64;
        }

        // Stream frames in batches. ConvexClient handles chunking + retry.
        let convex_t0 = std::time::Instant::now();
        if let Err(e) = state.convex.frames(&req.clip_id, &frames).await {
            tracing::error!("frames write failed: {e:#}");
            state.convex.progress(&req.clip_id, 0.5, Some("failed"), None,
                                  Some(&format!("frames write failed: {e}")), None, None).await;
            return Err(e);
        }
        t_extract.convex_write_ms += convex_t0.elapsed().as_millis() as u64;

        timings = t_extract;

        update(&registry, &job_id, 0.55, "indexing").await;
        state.convex.progress(&req.clip_id, 0.55, Some("indexing"),
                              Some(mean_conf), None, None, None).await;
    }

    if req.audio {
        let audio_t0 = std::time::Instant::now();
        match state.audio.process_clip(&req.source_path).await {
            Ok(payload) => {
                if !payload.segments.is_empty() {
                    if let Err(e) = state.convex
                        .audio(&req.clip_id, &payload.segments, payload.diar_confidence)
                        .await
                    {
                        tracing::warn!("audio write failed: {e:#}");
                    }
                }
                update(&registry, &job_id, 0.85, "indexing").await;
                state.convex.progress(&req.clip_id, 0.85, Some("indexing"),
                                      Some(mean_conf), None, None, None).await;
            }
            Err(e) => {
                tracing::warn!("audio extraction failed (continuing without): {e:#}");
            }
        }
        timings.audio_ms = audio_t0.elapsed().as_millis() as u64;
    }

    // ── audio classify (AST) ─────────────────────────────────────────
    if req.audio_classify {
        if let Some(ac) = state.audio_classify.clone() {
            let ac_t0 = std::time::Instant::now();
            let video = req.source_path.clone();
            let res = tokio::task::spawn_blocking(move ||
                ac.classify_video(&video)
            ).await;
            match res {
                Ok(Ok(labels)) => {
                    if let Err(e) = state.convex.audio_classify(&req.clip_id, &labels).await {
                        tracing::warn!("audio_classify write failed: {e:#}");
                    }
                    tracing::info!("audio_classify · {} windows · top labels: {}",
                        labels.windows,
                        labels.labels.iter().take(3)
                              .map(|l| format!("{}({:.2})", l.label, l.probability))
                              .collect::<Vec<_>>().join(", "));
                }
                Ok(Err(e)) => tracing::warn!("audio_classify failed: {e:#}"),
                Err(e)     => tracing::warn!("audio_classify task panicked: {e:#}"),
            }
            timings.audio_classify_ms = ac_t0.elapsed().as_millis() as u64;
        } else {
            tracing::warn!("audio_classify requested but pipeline didn't load");
        }
    }

    // ── audio signals ────────────────────────────────────────────────
    // Pure-Rust descriptors (no model). Decodes audio at 16 kHz mono
    // and computes RMS / ZCR / spectral / onset / tempo. Stored on the
    // clip, not per frame — the descriptor cadence is its own thing.
    if req.audio_signals {
        let as_t0 = std::time::Instant::now();
        let video = req.source_path.clone();
        let res = tokio::task::spawn_blocking(move ||
            crate::audio_signals::compute_for_video(&video)
        ).await;
        match res {
            Ok(Ok(sig)) => {
                if let Err(e) = state.convex.audio_signals(&req.clip_id, &sig).await {
                    tracing::warn!("audio_signals write failed: {e:#}");
                }
            }
            Ok(Err(e))  => tracing::warn!("audio_signals failed: {e:#}"),
            Err(e)      => tracing::warn!("audio_signals task panicked: {e:#}"),
        }
        timings.audio_signals_ms = as_t0.elapsed().as_millis() as u64;
    }

    if req.heads {
        // Heads already ran inline during extract_clip; this flag is
        // kept for forward-compat (e.g. re-running heads on cached
        // features without re-decoding video).
    }

    let final_status = if mean_conf >= 0.6 { "indexed" }
                       else if mean_conf >= 0.3 { "degraded" }
                       else                     { "indexed" };  // empty heads → indexed but flat
    update(&registry, &job_id, 1.0, final_status).await;
    state.convex.progress(&req.clip_id, 1.0, Some(final_status),
                          Some(mean_conf), None, None, Some(&timings)).await;
    tracing::info!(
        "analysis complete · {}ms total · decode {}ms · backbone {}ms · heads {}ms · focus {}ms · flow {}ms · depth {}ms · ocr {}ms · pose {}ms · face_rec {}ms · seg {}ms · audio {}ms · convex {}ms · {} frames",
        timings.total_ms, timings.decode_ms, timings.backbone_ms,
        timings.heads_ms, timings.focus_ms, timings.flow_ms, timings.depth_ms,
        timings.ocr_ms, timings.pose_ms, timings.face_rec_ms, timings.segmentation_ms,
        timings.audio_ms, timings.convex_write_ms, timings.frame_count,
    );
    Ok(())
}

async fn update(reg: &JobRegistry, id: &str, progress: f32, state: &str) {
    let mut jobs = reg.jobs.lock().await;
    if let Some(j) = jobs.get_mut(id) {
        j.progress = progress;
        j.state    = state.into();
    }
}

fn uuid_like() -> String {
    use sha2::{Digest, Sha256};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let mut h = Sha256::new();
    h.update(now.to_le_bytes());
    hex::encode(&h.finalize()[..6])
}
