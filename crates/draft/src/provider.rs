//! `VideoGenProvider` trait + capability negotiation + the async-poll
//! flow.
//!
//! Why sync trait methods? `submit` returns a `GenJob` *handle*; bytes
//! arrive through `poll` over time. Consumers that want async wrap the
//! sync surface (the FAL provider in P3.12d does exactly that — wraps
//! `reqwest`'s async client behind a `block_on`). Keeping the trait
//! sync makes mock implementations trivial and side-steps the
//! `async_trait` / dyn-trait gymnastics for the test path.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::draft::{Scene, SceneSource};
use crate::gen_types::{GenMode, GenModeKind, IdentityKind, LicenseTier};

// ---------------------------------------------------------------------------
// ProviderCaps
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProviderCaps {
    /// Which `GenMode` discriminants this provider accepts.
    pub modes:                Vec<GenModeKind>,
    /// Which structural axes the provider consumes.
    pub structural:           StructuralAxes,
    /// Which semantic inputs the provider accepts.
    pub semantic:             SemanticAxes,
    /// Which identity input shapes the provider accepts.
    pub identity_inputs:      Vec<IdentityKind>,
    /// Maximum scene duration the provider can produce in ms.
    pub max_duration_ms:      u32,
    /// Whether the provider produces deterministic output for a given
    /// seed.
    pub deterministic_seeds:  bool,
    /// Whether the provider can emit a multi-scene sequence in one
    /// call (lets drafting batch identity-sharing scenes).
    pub multi_scene_batching: bool,
    /// License tier of the provider's output. Captured per-receipt.
    pub commercial_license:   LicenseTier,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StructuralAxes {
    pub wireframe: bool,
    pub depth:     bool,
    pub edge:      bool,
    pub pose:      bool,
    pub layout_bbox: bool,
    pub motion:    bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SemanticAxes {
    pub clip_image_emb: bool,
    pub clip_text_emb:  bool,
    pub palette:        bool,
    pub style_prompt:   bool,
}

// ---------------------------------------------------------------------------
// Cost / Job / Status / Failure
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cost {
    pub usd:           f64,
    /// Estimated wall-clock render time in ms. Drafting compares to
    /// `Scene.budget_ms` for the per-scene fallback ladder.
    pub render_ms:     u32,
    pub deterministic: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct GenJob {
    pub provider: String,
    pub job_id:   String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum GenStatus {
    Pending,
    InProgress { eta_ms: Option<u32>, progress: f32 },
    Ready      { bytes_path: PathBuf, receipt: GenReceipt },
    Failed     { reason: GenFailure },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum GenFailure {
    /// Provider's safety filter rejected the prompt — surface to the
    /// user, don't silently retry.
    ContentPolicy { detail: String },
    Timeout,
    ProviderDown { detail: String },
    /// Our scene-graph tests rejected the returned bytes (P3.12f).
    QualityCheckFailed { failures: Vec<String> },
    /// Any other provider-specific error.
    Other(String),
}

/// Receipt captured the moment a `Ready` status arrives. Persisted
/// into the asset map's `generated/` section (see P3.12g) and used as
/// the cache key for re-renders.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GenReceipt {
    pub provider:           String,
    pub model:              String,
    pub mode:               GenMode,
    pub prompt:             String,
    pub seed:               u64,
    /// Hash of the (structural + semantic + temporal + identity)
    /// inputs. Anything changed forces a regen; nothing changed
    /// reuses the bytes.
    pub bundle_hash:        [u8; 32],
    pub bytes_path:         PathBuf,
    pub cost_usd:           f64,
    pub duration_ms:        u32,
    pub commercial_license: LicenseTier,
    pub generated_at:       i64,
}

// ---------------------------------------------------------------------------
// Trait
// ---------------------------------------------------------------------------

/// The provider trait. Sync methods; async impls wrap their internals.
/// Drafting calls `capabilities()` *before* `submit()` and only sends
/// what the provider declared it consumes.
pub trait VideoGenProvider: Send + Sync {
    fn name(&self) -> &str;
    fn capabilities(&self) -> ProviderCaps;
    fn estimate_cost(&self, scene: &Scene) -> Result<Cost, ProviderError>;
    fn submit(&self, scene: &Scene) -> Result<GenJob, ProviderError>;
    fn poll(&self, job: &GenJob) -> Result<GenStatus, ProviderError>;
}

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("scene is not gen-eligible: {0}")]
    NotGenScene(String),
    #[error("config error: {0}")]
    Config(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("provider rejected the request: {0}")]
    Rejected(String),
}

// ---------------------------------------------------------------------------
// Negotiation: scene + provider compatibility check
// ---------------------------------------------------------------------------

/// Validate that a scene's gen mode is in the provider's capability
/// set. Returns Err with a specific reason on mismatch — the caller
/// surfaces this verbatim into the agent loop's diagnostic. The PRD's
/// "ProviderCaps negotiation rejects scene/provider pairings that
/// request unsupported modes" is exactly this function.
pub fn validate_scene_provider(
    scene:    &Scene,
    provider: &dyn VideoGenProvider,
) -> Result<(), String> {
    let SceneSource::Generated { spec, .. } = &scene.source else {
        return Err(format!("scene '{}' is not Generated; provider validation N/A", scene.id));
    };

    let caps = provider.capabilities();
    let want = spec.mode.discriminant();
    let supported: HashSet<GenModeKind> = caps.modes.iter().copied().collect();
    if !supported.contains(&want) {
        return Err(format!(
            "provider '{}' does not support mode {:?} (caps: {:?})",
            provider.name(), want, caps.modes,
        ));
    }

    if scene.duration_ms > caps.max_duration_ms && caps.max_duration_ms > 0 {
        return Err(format!(
            "scene '{}' duration {}ms exceeds provider '{}' max {}ms",
            scene.id, scene.duration_ms, provider.name(), caps.max_duration_ms,
        ));
    }

    if let Some(id) = &spec.identity {
        if !caps.identity_inputs.contains(&id.kind()) {
            return Err(format!(
                "provider '{}' does not accept IdentityKind {:?}",
                provider.name(), id.kind(),
            ));
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Mock provider (test-only) — exercises the trait + status state machine
// without an external service.
// ---------------------------------------------------------------------------

/// Mock provider that returns deterministic results. Holds an internal
/// step counter so tests can drive the state machine: first poll →
/// Pending; second → InProgress; third → Ready.
#[cfg(test)]
pub struct MockProvider {
    pub name:  String,
    pub caps:  ProviderCaps,
    pub poll_step: std::sync::Mutex<std::collections::HashMap<String, u32>>,
}

#[cfg(test)]
impl MockProvider {
    pub fn permissive(name: &str) -> Self {
        Self {
            name: name.into(),
            caps: ProviderCaps {
                modes: vec![
                    GenModeKind::Text2Vid, GenModeKind::Img2Vid,
                    GenModeKind::RefCond, GenModeKind::ControlVid, GenModeKind::V2V,
                ],
                structural: StructuralAxes {
                    wireframe: true, depth: true, edge: true,
                    pose: true, layout_bbox: true, motion: true,
                },
                semantic: SemanticAxes {
                    clip_image_emb: true, clip_text_emb: true,
                    palette: true, style_prompt: true,
                },
                identity_inputs: vec![
                    IdentityKind::Person, IdentityKind::Product,
                    IdentityKind::Location, IdentityKind::Style,
                ],
                max_duration_ms: 60_000,
                deterministic_seeds: true,
                multi_scene_batching: false,
                commercial_license: LicenseTier::Commercial,
            },
            poll_step: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    pub fn img2vid_only(name: &str) -> Self {
        let mut m = Self::permissive(name);
        m.caps.modes = vec![GenModeKind::Img2Vid];
        m
    }
}

#[cfg(test)]
impl VideoGenProvider for MockProvider {
    fn name(&self) -> &str { &self.name }
    fn capabilities(&self) -> ProviderCaps { self.caps.clone() }

    fn estimate_cost(&self, scene: &Scene) -> Result<Cost, ProviderError> {
        let SceneSource::Generated { .. } = &scene.source else {
            return Err(ProviderError::NotGenScene(scene.id.clone()));
        };
        Ok(Cost {
            usd: (scene.duration_ms as f64 / 1000.0) * 0.10,
            render_ms: scene.duration_ms.saturating_mul(2),
            deterministic: true,
        })
    }

    fn submit(&self, scene: &Scene) -> Result<GenJob, ProviderError> {
        let SceneSource::Generated { .. } = &scene.source else {
            return Err(ProviderError::NotGenScene(scene.id.clone()));
        };
        Ok(GenJob {
            provider: self.name.clone(),
            job_id:   format!("mock-{}", scene.id),
        })
    }

    fn poll(&self, job: &GenJob) -> Result<GenStatus, ProviderError> {
        let mut steps = self.poll_step.lock().unwrap();
        let step = steps.entry(job.job_id.clone()).or_insert(0);
        *step += 1;
        match *step {
            1 => Ok(GenStatus::Pending),
            2 => Ok(GenStatus::InProgress { eta_ms: Some(500), progress: 0.5 }),
            _ => Ok(GenStatus::Ready {
                bytes_path: PathBuf::from(format!("/mock/{}.mp4", job.job_id)),
                receipt: GenReceipt {
                    provider: self.name.clone(),
                    model: "mock-v0".into(),
                    mode: GenMode::Img2Vid {
                        init_frame: crate::gen_types::FrameRef::Wireframe { frame_index: 0 },
                    },
                    prompt: "(mock prompt)".into(),
                    seed: 42,
                    bundle_hash: [0; 32],
                    bytes_path: PathBuf::from(format!("/mock/{}.mp4", job.job_id)),
                    cost_usd: 0.10,
                    duration_ms: 1000,
                    commercial_license: self.caps.commercial_license,
                    generated_at: 0,
                },
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::GenSpec;
    use crate::gen_types::{ControlBundle, FrameRef, IdentityKind, IdentityRef};

    fn gen_scene(mode: GenMode, identity: Option<IdentityRef>) -> Scene {
        Scene {
            id: "s1".into(),
            duration_ms: 3000,
            source: SceneSource::Generated {
                prompt: "test".into(),
                spec: GenSpec {
                    kind: crate::gen_types::GenKind::AiVideo { duration_ms: 3000 },
                    mode,
                    control: ControlBundle::default(),
                    provider: None,
                    budget_ms: None,
                    identity,
                },
            },
            role: None,
            overlays: Vec::new(),
            motion_intent: None,
            fade_in_ms: 0,
            fade_out_ms: 0,
        }
    }

    #[test]
    fn permissive_provider_accepts_all_modes() {
        let p = MockProvider::permissive("perm");
        let modes = [
            GenMode::Text2Vid,
            GenMode::Img2Vid { init_frame: FrameRef::Wireframe { frame_index: 0 } },
        ];
        for m in modes {
            let s = gen_scene(m, None);
            assert!(validate_scene_provider(&s, &p).is_ok());
        }
    }

    #[test]
    fn img2vid_only_provider_rejects_text2vid() {
        let p = MockProvider::img2vid_only("img");
        let s = gen_scene(GenMode::Text2Vid, None);
        let r = validate_scene_provider(&s, &p);
        assert!(r.is_err());
        let msg = r.unwrap_err();
        assert!(msg.contains("Text2Vid") && msg.contains("Img2Vid"),
                "expected mode-mismatch diagnostic, got: {msg}");
    }

    #[test]
    fn validate_rejects_oversize_duration() {
        let p = MockProvider {
            caps: ProviderCaps { max_duration_ms: 1000, ..MockProvider::permissive("p").caps },
            ..MockProvider::permissive("p")
        };
        let s = gen_scene(
            GenMode::Img2Vid { init_frame: FrameRef::Wireframe { frame_index: 0 } },
            None,
        );
        // Default scene duration in gen_scene() is 3000ms; cap is 1000.
        assert!(validate_scene_provider(&s, &p).is_err());
    }

    #[test]
    fn validate_rejects_missing_identity_kind() {
        let mut p = MockProvider::permissive("p");
        p.caps.identity_inputs = vec![IdentityKind::Product]; // no Person
        let id = IdentityRef::Reference {
            name: "p".into(),
            kind: IdentityKind::Person,
            asset: crate::gen_types::AssetRef::new("a"),
        };
        let s = gen_scene(GenMode::Text2Vid, Some(id));
        let r = validate_scene_provider(&s, &p);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("Person"));
    }

    #[test]
    fn validate_rejects_non_gen_scene() {
        let mut s = gen_scene(GenMode::Text2Vid, None);
        s.source = SceneSource::Clip { asset_id: "a".into(), in_ms: 0, out_ms: 1000 };
        let p = MockProvider::permissive("p");
        let r = validate_scene_provider(&s, &p);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("not Generated"));
    }

    #[test]
    fn estimate_cost_scales_with_duration() {
        let p = MockProvider::permissive("p");
        let mut s = gen_scene(GenMode::Text2Vid, None);
        s.duration_ms = 1000;
        let c1 = p.estimate_cost(&s).unwrap();
        s.duration_ms = 5000;
        let c5 = p.estimate_cost(&s).unwrap();
        assert!(c5.usd > c1.usd);
        assert!(c5.render_ms > c1.render_ms);
    }

    #[test]
    fn estimate_cost_rejects_non_gen_scene() {
        let p = MockProvider::permissive("p");
        let mut s = gen_scene(GenMode::Text2Vid, None);
        s.source = SceneSource::Still { asset_id: "a".into(), at_ms: 0 };
        assert!(matches!(p.estimate_cost(&s), Err(ProviderError::NotGenScene(_))));
    }

    #[test]
    fn submit_then_poll_walks_the_state_machine() {
        let p = MockProvider::permissive("p");
        let s = gen_scene(GenMode::Text2Vid, None);
        let job = p.submit(&s).expect("submit should succeed");
        // First poll → Pending
        let s1 = p.poll(&job).unwrap();
        assert!(matches!(s1, GenStatus::Pending));
        // Second poll → InProgress
        let s2 = p.poll(&job).unwrap();
        assert!(matches!(s2, GenStatus::InProgress { .. }));
        // Third poll → Ready (with receipt)
        let s3 = p.poll(&job).unwrap();
        match s3 {
            GenStatus::Ready { receipt, bytes_path } => {
                assert_eq!(receipt.provider, "p");
                assert!(bytes_path.to_string_lossy().contains("mock-s1"));
                assert_eq!(receipt.commercial_license, LicenseTier::Commercial);
            }
            other => panic!("expected Ready, got {:?}", other),
        }
    }

    #[test]
    fn provider_caps_round_trip_through_json() {
        let caps = MockProvider::permissive("x").caps;
        let s = serde_json::to_string(&caps).unwrap();
        let _back: ProviderCaps = serde_json::from_str(&s).unwrap();
    }

    #[test]
    fn gen_failure_variants_round_trip() {
        let cases = [
            GenFailure::ContentPolicy { detail: "x".into() },
            GenFailure::Timeout,
            GenFailure::ProviderDown { detail: "503".into() },
            GenFailure::QualityCheckFailed { failures: vec!["test:foo".into()] },
            GenFailure::Other("anything".into()),
        ];
        for c in cases {
            let s = serde_json::to_string(&c).unwrap();
            let back: GenFailure = serde_json::from_str(&s).unwrap();
            assert_eq!(back, c);
        }
    }
}
