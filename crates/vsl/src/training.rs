//! Head training. Frozen DINOv3 backbone + small MLP heads trained on
//! labeled data from the Convex `reframeLabels` table + scraped corpora
//! from Unsplash (still images) and Pexels (video).
//!
//! Training is offline — kicked off via `cargo run -- train <head>` (TODO
//! wire as a separate binary or a subcommand). The runtime worker only
//! consumes already-trained heads from `models/heads/*.safetensors`.
//!
//! Heads, in priority order:
//!   - face          : MLP over patch features → per-pixel face heatmap
//!   - primary       : ranks DetectedObjects in a frame; picks top-k
//!   - saliency      : per-patch importance score (used as fallback)
//!   - text          : (eventually) supersedes Florence-2 in v0
//!   - lip_sync      : audio embedding + face features → sync confidence

#[allow(dead_code)]
pub struct TrainingConfig {
    pub head:        String,           // "face" | "primary" | "saliency" | ...
    pub epochs:      u32,
    pub batch_size:  u32,
    pub lr:          f32,
    pub corpus_dirs: Vec<String>,      // local paths to scraped Unsplash/Pexels
    pub labels_url:  String,           // Convex query URL for reframeLabels
}

#[allow(dead_code)]
pub async fn train_head(_cfg: TrainingConfig) -> anyhow::Result<()> {
    // TODO:
    //   1. fetch labels from Convex (paginate reframeLabels by_user_kind)
    //   2. for each labeled (clipId, frameIdx) load DINO features from cache
    //   3. for negatives: scrape additional Unsplash/Pexels frames + auto-label
    //      (faces from MediaPipe as a teacher, primary-subject = largest face)
    //   4. supervised contrastive on frozen DINO patch features
    //   5. save → models/heads/<head>.safetensors
    Ok(())
}

/// Pull recent labels from Convex. Used both for training and for
/// the labeling-studio's "show me my recent picks" view.
#[allow(dead_code)]
pub async fn fetch_labels(_convex_url: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    // TODO: GET against Convex query URL, paginate, return JSON rows.
    Ok(vec![])
}
