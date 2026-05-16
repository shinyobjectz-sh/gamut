//! Drafting consumers — thin orchestration layers that turn engine
//! primitives into single-call APIs the existing apps consume.
//!
//! Each consumer module is a *facade*, not a re-implementation: they
//! wire `place_overlay` + `suggest_halo` + AR projection into one
//! call that producers (app, packages/gamut/crates/vsl, the
//! agent runtime) drive without touching the engine internals.
//!
//! The PRD calls these out as P3.13:
//!   - captions  → caption placement consumer
//!   - overlay   → product / lower-third / chrome
//!   - thumbnail → auto-pick the best frame for a thumbnail
//!   - reframe   → existing planner becomes one consumer of stage-map regions
//!   - review    → agent compositional review hook

pub mod captions;
pub mod product_overlay;
pub mod thumbnail;
pub mod reframe;
pub mod review;
