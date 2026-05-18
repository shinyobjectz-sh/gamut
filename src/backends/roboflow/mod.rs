//! Roboflow-hosted vision adapters. All adapters share the
//! [`crate::backends::fal::RoboflowClient`] for auth + HTTP + caching
//! (Roboflow uses `?api_key=…` query-param auth via `ROBOFLOW_API_KEY`).
//!
//! Wired models (epic wb-f2ul):
//! - `doctr` — `OcrBackend` cluster (B2, this commit).
//!
//! Future:
//! - `clip` — `IdentitySimilarity` cluster (B1).

pub mod doctr;

pub use doctr::RoboflowDoctrOcrAdapter;
