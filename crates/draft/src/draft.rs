//! `Draft` — typed scene-list-and-rules the agent ships. Same shape
//! whether wireframe-rendered or pixel-rendered; round-trip parity
//! between the two is enforced by P3.10's wireframe renderer round-trip
//! test against the engine's scene-graph builder.
//!
//! The PRD's typed values:
//!   * `Draft`         — top-level
//!   * `Scene`         — one beat
//!   * `SceneSource`   — Clip / Generated / Still
//!   * `TransitionSpec`— how to enter the scene
//!   * `OverlaySpec`   — captions / product cards / chrome
//!
//! `SceneSource::Generated` lands in P3.12a; this module ships the
//! Clip and Still variants now and leaves `Generated` for the
//! generative phase to extend.

use serde::{Deserialize, Serialize};

use colorwave_compose::transitions::Transition;

use crate::gen_types::{ControlBundle, GenKind, GenMode, IdentityRef};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Draft {
    /// Stable id derived from (asset_map_hash, brief_hash, engine_version).
    /// Same inputs → same id; the determinism contract.
    pub id: String,

    /// Engine version this draft is compatible with. Bumps invalidate
    /// the draft (and any wireframe / receipt cached against it).
    pub engine_version: u32,

    /// Inception timestamp, as Unix epoch seconds. NOT used for the
    /// determinism check (the parity invariant is "modulo created_at").
    pub created_at: i64,

    pub scenes: Vec<Scene>,

    /// Transitions, indexed by the *destination* scene. `transitions[i]`
    /// is how scene `i` is entered (so `transitions[0]` is the opener).
    pub transitions: Vec<TransitionSpec>,

    /// Project-level overlays that appear across every scene (lower
    /// thirds, watermarks, persistent captions). Per-scene overlays
    /// live on `Scene.overlays`.
    pub project_overlays: Vec<OverlaySpec>,

    /// Aspect ratios the draft is intended to render in.
    pub aspect_ratios: Vec<String>,

    /// Notes the agent surfaces alongside the draft (decisions, asks,
    /// flagged tradeoffs). Free-form for the user.
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scene {
    /// Stable id within the draft. Stable across regenerations as
    /// long as the asset map + brief don't change for this scene.
    pub id: String,

    /// Scene duration in milliseconds.
    pub duration_ms: u32,

    /// Where the pixels come from.
    pub source: SceneSource,

    /// Optional role tag — drafting threads consistent identities
    /// across scenes that share a role (P3.12a feature; the field
    /// ships now so identity-aware scenes don't need a Draft schema
    /// bump later).
    #[serde(default)]
    pub role: Option<String>,

    /// Per-scene overlays.
    #[serde(default)]
    pub overlays: Vec<OverlaySpec>,

    /// Free-form motion intent the agent wrote ("dolly in", "static
    /// hold on subject"). Both wireframe and gen consumers read this.
    #[serde(default)]
    pub motion_intent: Option<String>,

    /// Optional in/out fades in milliseconds.
    #[serde(default)]
    pub fade_in_ms:  u32,
    #[serde(default)]
    pub fade_out_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SceneSource {
    /// Use a real clip from the asset map.
    Clip {
        asset_id: String,
        in_ms:    u32,
        out_ms:   u32,
    },
    /// Use a still + Ken Burns (or a single held frame).
    Still {
        asset_id: String,
        at_ms:    u32,
    },
    /// Generated content. P3.9 shipped with `prompt` only; P3.12a
    /// bundles the rich gen payload behind a single `spec: GenSpec`
    /// field so the variant grows by one field rather than six.
    /// `#[serde(default)]` keeps older drafts (no spec field) parsing
    /// fine — they get a default GenSpec with TitleCard kind +
    /// Text2Vid mode + empty control bundle.
    Generated {
        prompt:    String,
        #[serde(default)]
        spec:      GenSpec,
    },
}

/// All the gen-specific fields for a `Generated` scene. Bundled into
/// one struct so the `SceneSource` enum stays terse and so we can
/// extend the gen payload over time without re-introducing the field
/// at every construction site.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GenSpec {
    #[serde(default)]
    pub kind:      GenKind,
    #[serde(default)]
    pub mode:      GenMode,
    #[serde(default)]
    pub control:   ControlBundle,
    /// Provider name (e.g. `"fal"`, `"html"`). None = drafting hasn't
    /// picked yet; runtime resolution chooses.
    #[serde(default)]
    pub provider:  Option<String>,
    /// Hard cap on render time / cost in milliseconds. None = no
    /// per-scene cap (project-level budget still applies).
    #[serde(default)]
    pub budget_ms: Option<u32>,
    /// Project-level identity threaded through this scene's gen
    /// call. Same identity across scenes that share a subject.
    #[serde(default)]
    pub identity:  Option<IdentityRef>,
}

/// Helper: build a sensible default ControlBundle for an Img2Vid
/// scene. The wireframe at frame 0 is the init frame, AR drives
/// temporal axis, no semantic ref by default. Drafting calls this
/// when it picks `Generated` for a scene; consumers can refine.
pub fn default_img2vid_control(
    duration_ms:  u32,
    fps:          u32,
    aspect_ratio: &str,
    seed:         u64,
) -> ControlBundle {
    use crate::gen_types::{StructuralCond, SemanticCond, TemporalCond};
    ControlBundle {
        structural: StructuralCond::img2vid_default(),
        semantic:   SemanticCond::default(),
        temporal:   TemporalCond {
            duration_ms,
            fps,
            aspect_ratio: aspect_ratio.into(),
            beat_align_ms: Vec::new(),
        },
        identity:   None,
        seed,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionSpec {
    pub kind:        Transition,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlaySpec {
    /// What kind of overlay (caption / product / lower-third / etc.).
    pub kind:    String,

    /// Normalised position in the destination frame [0, 1]² —
    /// AR-stable per P3.4's projection rules.
    pub rect:    NormRect,

    /// Free-form payload (text content, product id, etc.). The
    /// renderer interprets per-kind.
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct NormRect {
    pub x: f32, pub y: f32, pub w: f32, pub h: f32,
}

impl NormRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
}
