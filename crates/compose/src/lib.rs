//! Compositional query engine.
//!
//! Two domains, one digest:
//!   * `from_pixels`     — analyses an existing frame (RGB8 + optional depth)
//!   * `from_scene_graph`— evaluates an agent-authored scene description
//!
//! Both produce a `CompositionalDigest`. A `Query` runs against the digest
//! without touching pixels again.
//!
//! See `docs/COMPOSITIONAL_QUERY_PRD.md`.

pub mod frame;
pub mod integral;
pub mod pixels;
pub mod digest;
pub mod stage;
pub mod query;
pub mod glyph;
pub mod halo;
pub mod ar;
pub mod transitions;
pub mod scene_graph;
pub mod test_runner;

#[cfg(feature = "gpu")]
pub mod gpu;

pub use digest::CompositionalDigest;
pub use frame::{Frame, DepthMap, EdgeMap, VarianceMap};
pub use stage::{StageMap, StageRegion, StageX, StageY, Depth, Salience, Density};
pub use query::{Query, QueryResult};
pub use halo::HaloSpec;

/// The internal resolution cap for pixel analysis. Frames larger than this
/// are downscaled before any digest pass — the PRD pins this to keep the
/// pixel pipeline off the critical path.
pub const INTERNAL_RESOLUTION_CAP: (u32, u32) = (384, 216);
