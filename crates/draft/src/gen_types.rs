//! Generative scene-fill type system. The PRD's framing: the `Draft`
//! itself is the control signal; `ControlBundle` is a per-provider
//! projection of the Draft into a provider's API shape. Same data,
//! different serialisation.
//!
//! Conditioning is split into four orthogonal axes so providers
//! consume only what they accept:
//!   * structural (depth / edge / pose / wireframe / motion)
//!   * semantic   (CLIP image embedding / palette / style prompt)
//!   * temporal   (duration / fps / AR / beat alignment)
//!   * identity   (project-level character / location / style refs)
//!
//! P3.12a ships the types. P3.12b ships the provider trait that
//! consumes them. P3.12c/d ship the first two providers.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// GenKind / GenMode
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum GenKind {
    /// Pure HTML title card (free, deterministic).
    #[default]
    TitleCard,
    /// HTML with animated layers (free, deterministic).
    MotionGraphic,
    /// Structural-conditioned video gen (image-to-video, control-video, etc.).
    AiVideo {
        duration_ms: u32,
    },
    /// AI image gen (still); consumers drive Ken-Burns / animation.
    AiImage {
        stills: u32,
    },
    /// Voice-over generation (TTS).
    AiVoiceover {
        text:     String,
        voice_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum GenMode {
    /// Text-only conditioning. Last-resort gen — we couldn't even
    /// produce an init frame from the wireframe.
    #[default]
    Text2Vid,
    /// Init frame + prompt. **Default for AiVideo today** — most
    /// accessible provider mode in 2026, highest quality/$.
    Img2Vid    { init_frame: FrameRef },
    /// Init frame + CLIP image embedding (or named identity ref) +
    /// prompt. The IP-Adapter pattern.
    RefCond    { init_frame: FrameRef, semantic_ref: SemanticRef },
    /// Full control video (depth/edge/pose) + optional init frame +
    /// optional semantic ref + prompt. Most controllable mode.
    ControlVid {
        #[serde(default)]
        init_frame:   Option<FrameRef>,
        #[serde(default)]
        semantic_ref: Option<SemanticRef>,
    },
    /// Source clip + style prompt. Real clip exists, wrong style.
    V2V        { source: AssetRef, structure_lock: bool },
}

/// Lightweight discriminant of a `GenMode`. Provider capabilities are
/// expressed in terms of these so the mode-selection check doesn't
/// need full payloads.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum GenModeKind { Text2Vid, Img2Vid, RefCond, ControlVid, V2V }

impl GenMode {
    pub fn discriminant(&self) -> GenModeKind {
        match self {
            GenMode::Text2Vid       => GenModeKind::Text2Vid,
            GenMode::Img2Vid    {..}=> GenModeKind::Img2Vid,
            GenMode::RefCond    {..}=> GenModeKind::RefCond,
            GenMode::ControlVid {..}=> GenModeKind::ControlVid,
            GenMode::V2V        {..}=> GenModeKind::V2V,
        }
    }
}

// ---------------------------------------------------------------------------
// FrameRef / SemanticRef / AssetRef
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum FrameRef {
    /// Frame N of the wireframe render of this scene.
    Wireframe { frame_index: u32 },
    /// A still asset from the asset map.
    AssetStill(AssetRef),
    /// A pre-rendered image (HTML render, agent-prepared mockup).
    PreRendered { path: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticRef {
    /// Identity reference from the asset map's project-level
    /// `identities[]` (P3.8).
    Identity { name: String },
    /// Asset clip whose CLIP image embedding should be used as the
    /// semantic guide.
    AssetClip(AssetRef),
    /// Direct embedding bytes (b64-encoded f32 vector).
    Embedding { vec_b64: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssetRef {
    pub asset_id: String,
}

impl AssetRef {
    pub fn new(id: impl Into<String>) -> Self { Self { asset_id: id.into() } }
}

// ---------------------------------------------------------------------------
// ControlBundle (structural / semantic / temporal axes)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ControlBundle {
    pub structural: StructuralCond,
    pub semantic:   SemanticCond,
    pub temporal:   TemporalCond,
    /// Project-level identity threaded through every gen call. Same
    /// across scenes that share a subject — kills cross-scene drift.
    #[serde(default)]
    pub identity:   Option<IdentityRef>,
    pub seed:       u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct StructuralCond {
    /// Whether to send the wireframe video as a control track.
    #[serde(default)]
    pub wireframe:   bool,
    /// Whether to send the depth track.
    #[serde(default)]
    pub depth:       bool,
    /// Whether to send the edge / Sobel track.
    #[serde(default)]
    pub edge:        bool,
    /// Whether to send pose keypoints (when available).
    #[serde(default)]
    pub pose:        bool,
    /// Whether to send the layout-bbox track (subject placement
    /// through time).
    #[serde(default)]
    pub layout_bbox: bool,
    /// Whether to send camera ego-motion intent.
    #[serde(default)]
    pub motion:      bool,
}

impl StructuralCond {
    /// Sensible default for the Img2Vid mode: just the init frame, no
    /// extra structural channels. Providers that accept more enable
    /// what they want via their own builders.
    pub fn img2vid_default() -> Self { Self::default() }

    /// Default for ControlVid: the full structural stack.
    pub fn controlvid_full() -> Self {
        Self {
            wireframe: true, depth: true, edge: true,
            pose: true, layout_bbox: true, motion: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SemanticCond {
    /// Optional CLIP image embedding (b64 of f32 bytes). Most
    /// controllable video gen models accept this as a style/content
    /// prompt (the IP-Adapter pattern).
    #[serde(default)]
    pub clip_image_emb_b64: Option<String>,
    /// Optional CLIP text embedding.
    #[serde(default)]
    pub clip_text_emb_b64:  Option<String>,
    /// Brand palette (hex strings). Empty = no palette constraints.
    #[serde(default)]
    pub palette:            Vec<String>,
    /// Free-form style prompt the agent emits.
    #[serde(default)]
    pub style_prompt:       Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct TemporalCond {
    pub duration_ms:   u32,
    pub fps:           u32,
    pub aspect_ratio:  String,
    /// Music-bed beats (in ms from the scene start) the gen MUST
    /// land on. Empty = no beat-alignment constraint.
    #[serde(default)]
    pub beat_align_ms: Vec<u32>,
}

// ---------------------------------------------------------------------------
// IdentityRef (project-level character / location / style consistency)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
// Use a non-conflicting tag — the variants' own `kind` field
// names IdentityKind (Person / Product / Location / Style), which
// is a different concept from the IdentityRef variant discriminator.
#[serde(tag = "ref_type", rename_all = "snake_case")]
pub enum IdentityRef {
    /// IP-Adapter-style identity: an embedding the gen model uses to
    /// lock who/what is in the frame. Built once from the asset map's
    /// reference clip; reused across every scene that shares this
    /// subject.
    Embedding {
        name:        String,
        kind:        IdentityKind,
        vec_b64:     String,
    },
    /// LoRA / DreamBooth / fine-tune handle. More expensive to set up,
    /// higher fidelity, persists across runs.
    FineTune {
        name:        String,
        kind:        IdentityKind,
        model_id:    String,
    },
    /// A canonical reference clip / still — providers without
    /// IP-Adapter support take the still as a generic image-ref input.
    Reference {
        name:        String,
        kind:        IdentityKind,
        asset:       AssetRef,
    },
}

impl IdentityRef {
    pub fn name(&self) -> &str {
        match self {
            IdentityRef::Embedding { name, .. } => name,
            IdentityRef::FineTune  { name, .. } => name,
            IdentityRef::Reference { name, .. } => name,
        }
    }
    pub fn kind(&self) -> IdentityKind {
        match self {
            IdentityRef::Embedding { kind, .. } => *kind,
            IdentityRef::FineTune  { kind, .. } => *kind,
            IdentityRef::Reference { kind, .. } => *kind,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum IdentityKind { Person, Product, Location, Style }

// ---------------------------------------------------------------------------
// LicenseTier (captured per receipt)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum LicenseTier {
    /// Provider explicitly forbids commercial use.
    NonCommercial,
    /// Commercial use allowed under provider terms.
    Commercial,
    /// Provider terms unclear / unstated. Treat as NonCommercial for
    /// safety; agent can override with explicit user ack.
    #[default]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gen_mode_discriminant_matches_variant() {
        assert_eq!(GenMode::Text2Vid.discriminant(), GenModeKind::Text2Vid);
        let m = GenMode::Img2Vid { init_frame: FrameRef::Wireframe { frame_index: 0 } };
        assert_eq!(m.discriminant(), GenModeKind::Img2Vid);
    }

    #[test]
    fn control_bundle_round_trips_through_json() {
        let b = ControlBundle {
            structural: StructuralCond::controlvid_full(),
            semantic: SemanticCond {
                clip_image_emb_b64: Some("AAAA".into()),
                clip_text_emb_b64:  None,
                palette:            vec!["#FF0000".into()],
                style_prompt:       Some("cinematic".into()),
            },
            temporal: TemporalCond {
                duration_ms: 5000, fps: 30,
                aspect_ratio: "16x9".into(),
                beat_align_ms: vec![500, 1000, 1500],
            },
            identity: Some(IdentityRef::Embedding {
                name: "protagonist".into(),
                kind: IdentityKind::Person,
                vec_b64: "ZZZZ".into(),
            }),
            seed: 42,
        };
        let s = serde_json::to_string(&b).unwrap();
        let back: ControlBundle = serde_json::from_str(&s).unwrap();
        assert_eq!(back, b);
    }

    #[test]
    fn structural_defaults_are_all_false() {
        let s = StructuralCond::default();
        assert!(!s.wireframe && !s.depth && !s.edge && !s.pose && !s.layout_bbox && !s.motion);
    }

    #[test]
    fn structural_controlvid_full_lights_everything() {
        let s = StructuralCond::controlvid_full();
        assert!(s.wireframe && s.depth && s.edge && s.pose && s.layout_bbox && s.motion);
    }

    #[test]
    fn identity_ref_accessors() {
        let id = IdentityRef::FineTune {
            name: "kitchen".into(),
            kind: IdentityKind::Location,
            model_id: "lora-kitchen-v1".into(),
        };
        assert_eq!(id.name(), "kitchen");
        assert_eq!(id.kind(), IdentityKind::Location);
    }

    #[test]
    fn frame_ref_round_trips() {
        let r = FrameRef::Wireframe { frame_index: 5 };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("wireframe"));
        let back: FrameRef = serde_json::from_str(&s).unwrap();
        assert_eq!(back, r);

        let r2 = FrameRef::AssetStill(AssetRef::new("hero"));
        let s2 = serde_json::to_string(&r2).unwrap();
        let back2: FrameRef = serde_json::from_str(&s2).unwrap();
        assert_eq!(back2, r2);
    }

    #[test]
    fn gen_mode_round_trips_with_payload() {
        let m = GenMode::ControlVid {
            init_frame: Some(FrameRef::Wireframe { frame_index: 0 }),
            semantic_ref: Some(SemanticRef::Identity { name: "protagonist".into() }),
        };
        let s = serde_json::to_string(&m).unwrap();
        let back: GenMode = serde_json::from_str(&s).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn license_tier_unknown_is_default() {
        let l = LicenseTier::default();
        assert_eq!(l, LicenseTier::Unknown);
    }

    #[test]
    fn semantic_ref_variants_distinguishable() {
        let a = SemanticRef::Identity { name: "p".into() };
        let b = SemanticRef::AssetClip(AssetRef::new("c1"));
        let c = SemanticRef::Embedding { vec_b64: "AAA".into() };
        let s_a = serde_json::to_string(&a).unwrap();
        let s_b = serde_json::to_string(&b).unwrap();
        let s_c = serde_json::to_string(&c).unwrap();
        assert!(s_a.contains("identity"));
        assert!(s_b.contains("asset_clip"));
        assert!(s_c.contains("embedding"));
    }

    #[test]
    fn identity_kind_round_trips_snake_case() {
        for k in [IdentityKind::Person, IdentityKind::Product,
                  IdentityKind::Location, IdentityKind::Style] {
            let s = serde_json::to_string(&k).unwrap();
            let back: IdentityKind = serde_json::from_str(&s).unwrap();
            assert_eq!(back, k);
        }
    }
}
