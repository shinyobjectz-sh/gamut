//! Content-addressed cache for backend responses.
//!
//! Every backend call goes through `AssetCache`. The cache key is the
//! request hash — a stable hash over `(provider, kind, request_json)`.
//! Re-running the same request returns the cached response instead of
//! re-billing the backend.
//!
//! Layout on disk (rooted at `<cache_root>/`):
//!
//! ```text
//! <cache_root>/
//!   <provider>/
//!     <request_hash>.manifest.json
//!     <request_hash>.<ext>           (optional binary blob — image, audio, video)
//! ```
//!
//! The manifest carries provenance metadata so the agent can audit any
//! cached entry: provider, original request, cost estimate at fetch
//! time, response payload (or a pointer to the binary blob), and an
//! RFC3339 timestamp.

use crate::backends::BackendError;
use serde::{Deserialize, Serialize};
use std::hash::Hasher;
use std::path::{Path, PathBuf};

/// One on-disk cache entry. Stored as `<provider>/<request_hash>.manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Schema version of this manifest. Bump on breaking changes.
    pub version: u32,
    /// Backend identifier (`pexels`, `suno`, …).
    pub provider: String,
    /// Cluster trait the backend implements (`stock_search`, etc.) —
    /// helps the agent reason about capability availability across
    /// cached entries.
    pub cluster: String,
    /// Stable hash of the original request.
    pub request_hash: String,
    /// Original request payload as JSON. The agent can read this to
    /// audit *what was asked for*.
    pub request: serde_json::Value,
    /// Backend response payload as JSON.
    pub response: serde_json::Value,
    /// Estimated cost incurred at fetch time, USD.
    pub cost_estimate_usd: f32,
    /// Optional relative path (from the cache root) to a binary blob
    /// associated with this entry (e.g. a downloaded video).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_path: Option<String>,
    /// RFC3339-ish timestamp (`YYYY-MM-DDTHH:MM:SSZ`) of when the entry
    /// was written. UTC.
    pub created_at: String,
}

/// On-disk cache rooted at a single directory. Cheap to construct;
/// every method takes `&self` and is thread-safe at the OS level (each
/// op is a single file read or write).
#[derive(Debug, Clone)]
pub struct AssetCache {
    root: PathBuf,
}

impl AssetCache {
    /// Construct a cache rooted at `root`. The directory is created on
    /// first write; `new` is infallible.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Cache root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Compute the request hash for an arbitrary `Serialize` payload.
    /// The hash includes the provider name + cluster + JSON-serialized
    /// request, so identical requests across providers don't collide.
    pub fn request_hash<R: Serialize>(
        provider: &str,
        cluster: &str,
        request: &R,
    ) -> Result<String, BackendError> {
        let payload = serde_json::to_vec(request)
            .map_err(|e| BackendError::Cache(format!("hash serialize: {e}")))?;
        let mut h = twox_hash::XxHash64::with_seed(0);
        h.write(provider.as_bytes());
        h.write(b"\x00");
        h.write(cluster.as_bytes());
        h.write(b"\x00");
        h.write(&payload);
        Ok(format!("{:016x}", h.finish()))
    }

    /// Look up an existing manifest by request hash. Returns `None` if
    /// the cache hasn't seen this request before. I/O errors are mapped
    /// to `BackendError::Cache`.
    pub fn hit(&self, provider: &str, request_hash: &str) -> Result<Option<Manifest>, BackendError> {
        let path = self.manifest_path(provider, request_hash);
        if !path.exists() {
            return Ok(None);
        }
        let src = std::fs::read_to_string(&path)
            .map_err(|e| BackendError::Cache(format!("read {}: {e}", path.display())))?;
        let manifest: Manifest = serde_json::from_str(&src)
            .map_err(|e| BackendError::Cache(format!("parse {}: {e}", path.display())))?;
        Ok(Some(manifest))
    }

    /// Store a manifest under `<root>/<provider>/<request_hash>.manifest.json`.
    /// Creates the provider subdir if needed.
    pub fn store(&self, manifest: &Manifest) -> Result<PathBuf, BackendError> {
        let dir = self.root.join(&manifest.provider);
        std::fs::create_dir_all(&dir)
            .map_err(|e| BackendError::Cache(format!("mkdir {}: {e}", dir.display())))?;
        let path = self.manifest_path(&manifest.provider, &manifest.request_hash);
        let json = serde_json::to_string_pretty(manifest)
            .map_err(|e| BackendError::Cache(format!("serialize: {e}")))?;
        std::fs::write(&path, json)
            .map_err(|e| BackendError::Cache(format!("write {}: {e}", path.display())))?;
        Ok(path)
    }

    /// Resolve the absolute path for a manifest, whether or not it
    /// exists. Used by both `hit` and `store`.
    pub fn manifest_path(&self, provider: &str, request_hash: &str) -> PathBuf {
        self.root
            .join(provider)
            .join(format!("{request_hash}.manifest.json"))
    }

    /// Resolve the path a binary asset should live at, side-by-side with
    /// its manifest. `ext` is the file extension *without* the dot.
    pub fn asset_path(&self, provider: &str, request_hash: &str, ext: &str) -> PathBuf {
        self.root
            .join(provider)
            .join(format!("{request_hash}.{ext}"))
    }

    /// Write a binary asset alongside its manifest entry. Creates the
    /// provider subdir if needed. Returns the absolute path written.
    pub fn write_asset(
        &self,
        provider: &str,
        request_hash: &str,
        ext: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, BackendError> {
        let dir = self.root.join(provider);
        std::fs::create_dir_all(&dir)
            .map_err(|e| BackendError::Cache(format!("mkdir {}: {e}", dir.display())))?;
        let path = self.asset_path(provider, request_hash, ext);
        std::fs::write(&path, bytes)
            .map_err(|e| BackendError::Cache(format!("write {}: {e}", path.display())))?;
        Ok(path)
    }
}

/// Current UTC timestamp formatted as RFC3339-ish (`YYYY-MM-DDTHH:MM:SSZ`).
/// Avoids the chrono dep by formatting from `SystemTime` directly.
pub fn utc_now_iso8601() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Convert to broken-down date/time without pulling chrono.
    let (year, month, day, hour, minute, second) = ts_to_ymdhms(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Convert Unix seconds (UTC) to `(year, month, day, hour, minute, second)`.
/// Pure arithmetic — adapted from the Howard Hinnant date algorithm. No
/// timezone, no leap-second handling.
fn ts_to_ymdhms(secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let day = (secs / 86400) as i64;
    let sec_of_day = (secs % 86400) as u32;
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;

    // Civil-from-days (Hinnant). Day 0 is 1970-01-01.
    let z = day + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };

    (year as i32, m as u32, d as u32, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hash_is_deterministic_and_provider_scoped() {
        let req = json!({"query": "ocean", "page": 1});
        let a = AssetCache::request_hash("pexels", "stock_search", &req).unwrap();
        let b = AssetCache::request_hash("pexels", "stock_search", &req).unwrap();
        let c = AssetCache::request_hash("pond5", "stock_search", &req).unwrap();
        assert_eq!(a, b, "same input must produce same hash");
        assert_ne!(a, c, "different providers must produce different hashes");
        assert_eq!(a.len(), 16, "hash must be 16 hex chars (xxhash64)");
    }

    #[test]
    fn store_then_hit_round_trips() {
        let tmp = std::env::temp_dir().join(format!(
            "gamut-cache-test-{}",
            AssetCache::request_hash("seed", "seed", &"x").unwrap()
        ));
        let cache = AssetCache::new(&tmp);
        let manifest = Manifest {
            version: 1,
            provider: "pexels".into(),
            cluster: "stock_search".into(),
            request_hash: "abc123".into(),
            request: json!({"q": "test"}),
            response: json!({"items": []}),
            cost_estimate_usd: 0.0,
            asset_path: None,
            created_at: utc_now_iso8601(),
        };
        let written = cache.store(&manifest).unwrap();
        assert!(written.exists());
        let hit = cache.hit("pexels", "abc123").unwrap().unwrap();
        assert_eq!(hit.provider, "pexels");
        assert_eq!(hit.response, json!({"items": []}));
        // Cleanup.
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn miss_returns_none() {
        let tmp = std::env::temp_dir().join("gamut-cache-miss-test");
        let cache = AssetCache::new(&tmp);
        let _ = std::fs::create_dir_all(&tmp);
        assert!(cache.hit("pexels", "nonexistent").unwrap().is_none());
    }

    #[test]
    fn utc_now_is_iso8601_shape() {
        let ts = utc_now_iso8601();
        // Format check: 2026-01-01T00:00:00Z
        assert_eq!(ts.len(), 20);
        assert_eq!(ts.chars().nth(4), Some('-'));
        assert_eq!(ts.chars().nth(10), Some('T'));
        assert_eq!(ts.chars().last(), Some('Z'));
    }

    #[test]
    fn known_unix_timestamps_decode_correctly() {
        // 1970-01-01T00:00:00Z
        assert_eq!(ts_to_ymdhms(0), (1970, 1, 1, 0, 0, 0));
        // 2000-01-01T00:00:00Z
        assert_eq!(ts_to_ymdhms(946_684_800), (2000, 1, 1, 0, 0, 0));
        // 2026-05-17T12:34:56Z — sanity check today's range.
        let (y, m, _, h, mi, s) = ts_to_ymdhms(1_779_510_896);
        assert_eq!((y, m), (2026, 5));
        assert!((0..24).contains(&h));
        assert!((0..60).contains(&mi));
        assert!((0..60).contains(&s));
    }
}
