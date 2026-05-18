//! Roboflow adapters — hosted models via `infer.roboflow.com`.
//!
//! Roboflow exposes a CLIP-embedding endpoint (`clip/embed_image`,
//! ViT-L/14 → 768-d vector) plus the usual object-detection / model
//! catalog. Auth is a `?api_key=…` query parameter, plumbed through the
//! shared [`HttpBackendClient`] under the `QueryParam` scheme.
//!
//! ## Submodules
//!
//! - [`clip`] — [`IdentitySimilarityBackend`] impl. Two embed calls +
//!   local cosine. ~$0.001 per check.

pub mod clip;

pub use clip::RoboflowClipAdapter;
