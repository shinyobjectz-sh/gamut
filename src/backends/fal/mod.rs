//! Fal AI adapters — one client, many cluster trait impls across
//! image/video/music.
//!
//! Per the `gamut-backend-consolidation` memory, Fal is the primary for
//! every image/video cluster and the open-weight music cluster:
//! - `RefConditionedMusicGen` — `musicgen` submodule (this commit)
//! - `Img2VidGen` — `img2vid` (planned; via fal-ai/kling-video)
//! - `Txt2VidGen` — `txt2vid` (planned; via fal-ai/veo or cogvideox)
//! - `ControlNetStillGen` — `controlnet` (planned; via fal-ai/flux-controlnet)
//!
//! All submodules share `FalClient` for auth + HTTP + error mapping.
//!
//! ## Auth
//!
//! Fal uses `Authorization: Key <id>:<secret>` with the full key string
//! (`<id>:<secret>`) read from the `FAL_KEY` environment variable.
//!
//! ## Sync vs queue
//!
//! Fal exposes both a sync endpoint (`https://fal.run/<model>`) that
//! blocks until the gen completes, and a queue endpoint
//! (`https://queue.fal.run/<model>`) that returns a request id you poll.
//! This client uses the sync endpoint — simpler, and short-form audio
//! gens (≤30s) typically complete inside the sync window.

use crate::backends::BackendError;
use crate::backends::cache::AssetCache;
use serde::de::DeserializeOwned;
use std::io::Read;
use std::path::PathBuf;

pub mod birefnet;
pub mod clip_similarity;
pub mod evf_sam;
pub mod flux_schnell;
pub mod kokoro;
pub mod musicgen;
pub mod seedream;
pub mod vision_verify;
pub mod wan_i2v;
pub mod wan_t2v;

pub use birefnet::FalBirefnetAdapter;
pub use clip_similarity::FalClipSimilarityAdapter;
pub use evf_sam::FalEvfSamAdapter;
pub use flux_schnell::FalFluxSchnellAdapter;
pub use kokoro::FalKokoroAdapter;
pub use musicgen::FalMusicGenAdapter;
pub use seedream::FalSeedreamEditAdapter;
pub use vision_verify::FalVisionVerifyAdapter;
pub use wan_i2v::FalWanI2vAdapter;
pub use wan_t2v::FalWanT2vAdapter;

/// Env var the API key is read from.
pub const KEY_ENV: &str = "FAL_KEY";

/// Sync endpoint base. Each gen completes inside the HTTP response.
pub const SYNC_BASE: &str = "https://fal.run";

/// Provider id prefix used in cache keys + manifests. Per-model
/// adapters extend this with their model path (e.g. `fal-musicgen`).
pub const PROVIDER_PREFIX: &str = "fal";

/// Shared Fal client. Cheap to clone into each cluster trait impl.
#[derive(Debug, Clone)]
pub struct FalClient {
    /// Full key string (`<id>:<secret>`).
    api_key: String,
    cache: AssetCache,
}

impl FalClient {
    /// Build from an explicit key + cache root. Useful for tests.
    pub fn with_key(api_key: impl Into<String>, cache_root: impl Into<PathBuf>) -> Self {
        Self {
            api_key: api_key.into(),
            cache: AssetCache::new(cache_root),
        }
    }

    /// Build from `FAL_KEY`. Returns `MissingCredential` when unset or
    /// empty.
    pub fn from_env(cache_root: impl Into<PathBuf>) -> Result<Self, BackendError> {
        let key = std::env::var(KEY_ENV)
            .map_err(|_| BackendError::MissingCredential(KEY_ENV.into()))?;
        if key.trim().is_empty() {
            return Err(BackendError::MissingCredential(KEY_ENV.into()));
        }
        Ok(Self::with_key(key, cache_root))
    }

    /// Read the API key. Adapter use only; never log or print.
    pub(crate) fn api_key(&self) -> &str {
        &self.api_key
    }

    /// Shared cache.
    pub fn cache(&self) -> &AssetCache {
        &self.cache
    }

    /// POST to the sync endpoint for `model_path` (e.g. `"fal-ai/musicgen"`).
    /// Returns the parsed response. Fal wraps the model output in a
    /// model-specific JSON shape — adapters deserialize into their own
    /// types.
    pub(crate) fn post_sync<B, R>(&self, model_path: &str, body: &B) -> Result<R, BackendError>
    where
        B: serde::Serialize,
        R: DeserializeOwned,
    {
        let url = format!("{SYNC_BASE}/{model_path}");
        let json_body = serde_json::to_string(body)
            .map_err(|e| BackendError::InvalidRequest(format!("serialize body: {e}")))?;
        let resp = ureq::post(&url)
            .set("Authorization", &format!("Key {}", self.api_key))
            .set("Accept", "application/json")
            .set("Content-Type", "application/json")
            .send_string(&json_body);

        match resp {
            Ok(r) => {
                let body = r
                    .into_string()
                    .map_err(|e| BackendError::Transport(e.to_string()))?;
                serde_json::from_str(&body)
                    .map_err(|e| BackendError::Decode(format!("fal {model_path}: {e}")))
            }
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                Err(BackendError::HttpStatus {
                    status,
                    body: truncate_body(&body),
                })
            }
            Err(e) => Err(BackendError::Transport(e.to_string())),
        }
    }

    /// Fetch a binary asset from a URL Fal returned in its response
    /// (typical pattern: model output JSON includes `audio_file.url`,
    /// `image.url`, etc.). The URL is signed and short-lived.
    pub(crate) fn fetch_asset(&self, url: &str) -> Result<Vec<u8>, BackendError> {
        let resp = ureq::get(url).call();
        match resp {
            Ok(r) => {
                let mut buf = Vec::with_capacity(64 * 1024);
                r.into_reader()
                    .read_to_end(&mut buf)
                    .map_err(|e| BackendError::Transport(format!("read asset: {e}")))?;
                if buf.is_empty() {
                    return Err(BackendError::Decode("empty asset response".into()));
                }
                Ok(buf)
            }
            Err(ureq::Error::Status(status, response)) => {
                let body = response.into_string().unwrap_or_default();
                Err(BackendError::HttpStatus {
                    status,
                    body: truncate_body(&body),
                })
            }
            Err(e) => Err(BackendError::Transport(e.to_string())),
        }
    }
}

/// Truncate a response body for inclusion in an error message.
pub(crate) fn truncate_body(body: &str) -> String {
    if body.len() <= 512 {
        body.to_string()
    } else {
        format!("{}…", &body[..512])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_env_var_is_explicit() {
        std::env::remove_var(KEY_ENV);
        let tmp = std::env::temp_dir().join("gamut-fal-no-env");
        let err = FalClient::from_env(&tmp).unwrap_err();
        match err {
            BackendError::MissingCredential(name) => assert_eq!(name, KEY_ENV),
            other => panic!("expected MissingCredential, got {other:?}"),
        }
    }

    #[test]
    fn explicit_key_holds_value() {
        let tmp = std::env::temp_dir().join("gamut-fal-explicit");
        let c = FalClient::with_key("id:secret", &tmp);
        assert_eq!(c.api_key(), "id:secret");
    }

    #[test]
    fn truncate_body_caps_at_512() {
        let long: String = "x".repeat(1000);
        let t = truncate_body(&long);
        assert!(t.ends_with('…'));
        assert!(t.chars().count() <= 513);
    }
}
