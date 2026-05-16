//! Drafting layer for the compositional engine.
//!
//! Three big surfaces, in dependency order:
//!   * `asset_map`  — read the project's JSONC asset map (claude.md)
//!   * `draft`      — Draft / Scene / SceneSource types + heuristics
//!   * `agent_loop` — drive the iterate-on-failure loop (P3.11)
//!
//! P3.8 ships the asset map. P3.9–P3.11 layer on top.

pub mod asset_map;
pub mod brief;
pub mod gen_types;
pub mod provider;
pub mod html_provider;
pub mod fal_provider;
pub mod budget;
pub mod quality;
pub mod receipts;
pub mod iterate_gate;
pub mod consumers;
pub mod draft;
pub mod heuristics;
pub mod builder;
pub mod wireframe;
pub mod agent_loop;

pub use brief::Brief;
pub use draft::{Draft, NormRect, OverlaySpec, Scene, SceneSource, TransitionSpec};
