//! In-process Visual Spatial Learner runtime.
//!
//! The crate still ships a standalone HTTP binary for browser/dev flows, but
//! the Tauri desktop app links this library directly and invokes extraction
//! through native commands instead of reaching back out to localhost.

pub mod aesthetic;
pub mod analysis;
pub mod audio;
pub mod audio_classify;
pub mod audio_signals;
pub mod cache;
pub mod clip;
pub mod convex_client;
pub mod depth;
pub mod dino;
pub mod face_rec;
pub mod flow;
pub mod focus;
pub mod gaze;
pub mod heads;
pub mod inference;
pub mod ocr;
pub mod pose;
pub mod sam3;
pub mod sampler;
pub mod server;
pub mod timings;
pub mod tracking;
pub mod training;
pub mod types;

use anyhow::Result;
use std::sync::Arc;

#[derive(Clone)]
pub struct Config {
    pub bind_addr:        String,
    pub cache_dir:        String,
    pub models_dir:       String,
    pub worker_secret:    String,
    pub convex_site_url:  String,
    pub groq_api_key:     String,
    pub hf_token:         String,
    pub pexels_api_key:   String,
    pub unsplash_access:  String,
    pub python:           String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let env = |k: &str| std::env::var(k).map_err(|_| anyhow::anyhow!("missing env {k}"));
        let env_or = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
        Ok(Self {
            bind_addr:       env_or("REFRAME_WORKER_ADDR", "127.0.0.1:8787"),
            cache_dir:       env_or("REFRAME_CACHE_DIR",   "./cache"),
            models_dir:      env_or("REFRAME_MODELS_DIR",  "./models"),
            worker_secret:   env_or("REFRAME_WORKER_SECRET", "dev-shared-secret"),
            convex_site_url: env("VITE_CONVEX_SITE_URL")?,
            groq_api_key:    env("GROQ_API_KEY")?,
            hf_token:        env("HF_TOKEN")?,
            pexels_api_key:  env_or("PEXELS_API_KEY",   ""),
            unsplash_access: env_or("UNSPLASH_ACCESS_KEY", ""),
            python:          env_or("REFRAME_PYTHON",  "python3"),
        })
    }
}

#[derive(Clone)]
pub struct Runtime {
    state:    server::AppState,
    registry: Arc<server::JobRegistry>,
}

impl Runtime {
    pub async fn from_env() -> Result<Self> {
        let cfg = Config::from_env()?;
        Self::new(cfg).await
    }

    pub async fn new(cfg: Config) -> Result<Self> {
        let state = build_state(cfg).await?;
        Ok(Self {
            state,
            registry: Arc::new(server::JobRegistry::default()),
        })
    }

    pub fn health(&self) -> serde_json::Value {
        serde_json::json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") })
    }

    pub async fn extract(&self, req: server::ExtractRequest) -> Result<server::ExtractResponse> {
        server::submit_extraction(self.state.clone(), self.registry.clone(), req).await
    }

    pub async fn cancel(&self, job_id: &str) -> bool {
        server::cancel_job(self.registry.clone(), job_id).await
    }
}

pub async fn run_http_from_env() -> Result<()> {
    let cfg = Config::from_env()?;
    tracing::info!("worker starting on {}", cfg.bind_addr);
    let state = build_state(cfg).await?;
    server::serve(state).await
}

async fn build_state(cfg: Config) -> Result<server::AppState> {
    let cache  = Arc::new(cache::Cache::open(&cfg.cache_dir)?);
    let dino   = Arc::new(dino::Dino::load(&cfg).await?);
    let audio  = Arc::new(audio::AudioRunner::new(&cfg)?);
    let heads  = Arc::new(heads::Heads::load(&cfg.models_dir)?);
    let convex = Arc::new(convex_client::ConvexClient::new(&cfg)?);

    let ocr_lang = std::env::var("REFRAME_OCR_LANG").unwrap_or_else(|_| "en".into());
    let ocr_pipeline = match ocr::OcrPipeline::load(
        std::path::Path::new(&cfg.models_dir), &cfg.hf_token, &ocr_lang,
    ).await {
        Ok(p)  => { tracing::info!("OCR pipeline ready (lang={ocr_lang})"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("OCR unavailable: {e:#}"); None }
    };

    let clip_pipeline = match clip::ClipImageEncoder::load_b32(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("CLIP ViT-B/32 ready (CoreML EP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("CLIP unavailable: {e:#}"); None }
    };

    let clip_text_pipeline = match clip::ClipTextEncoder::load(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("CLIP text encoder ready (CoreML EP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("CLIP text encoder unavailable: {e:#}"); None }
    };

    let aesthetic_pipeline = match aesthetic::AestheticPipeline::load(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("aesthetic pipeline ready (CLIP-L/14 + MLP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("aesthetic unavailable: {e:#}"); None }
    };

    let audio_classify_pipeline = match audio_classify::AudioClassifyPipeline::load(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("audio_classify pipeline ready (CoreML EP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("audio_classify unavailable: {e:#}"); None }
    };

    let depth_pipeline = match depth::DepthPipeline::load(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("depth pipeline ready (CoreML EP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("depth unavailable: {e:#}"); None }
    };

    let pose_pipeline = match pose::PosePipeline::load(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("pose pipeline ready (CoreML EP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("pose unavailable: {e:#}"); None }
    };

    let face_rec_pipeline = match face_rec::FaceRecPipeline::load(
        std::path::Path::new(&cfg.models_dir),
    ).await {
        Ok(p)  => { tracing::info!("face_rec pipeline ready (CoreML EP)"); Some(Arc::new(p)) }
        Err(e) => { tracing::warn!("face_rec unavailable: {e:#}"); None }
    };

    let sam3_enabled = std::env::var("REFRAME_ENABLE_SAM3")
        .ok().map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false);
    let sam3_pipeline = if sam3_enabled {
        match sam3::Sam3Pipeline::load(std::path::Path::new(&cfg.models_dir)).await {
            Ok(p)  => { tracing::info!("SAM3 pipeline ready (CoreML EP)"); Some(Arc::new(p)) }
            Err(e) => { tracing::warn!("SAM3 unavailable: {e:#}"); None }
        }
    } else {
        tracing::info!("SAM3 disabled (set REFRAME_ENABLE_SAM3=1 to load)");
        None
    };
    if heads.is_empty() {
        tracing::warn!("no heads loaded — frames will index with empty objects[]. Train one with `python tools/train-face-head.py`.");
    }

    Ok(server::AppState {
        cfg,
        cache,
        dino,
        audio,
        heads,
        convex,
        ocr:            ocr_pipeline,
        face_rec:       face_rec_pipeline,
        pose:           pose_pipeline,
        depth:          depth_pipeline,
        clip:           clip_pipeline,
        clip_text:      clip_text_pipeline,
        aesthetic:      aesthetic_pipeline,
        audio_classify: audio_classify_pipeline,
        sam3:           sam3_pipeline,
    })
}
