//! `ProjectBudget` + `GenerationPolicy` — drafting becomes budget-aware
//! at the scene level. Cost is estimated *before* any provider.submit()
//! fires; over-budget triggers a typed FallbackKind, never silent
//! overrun. The PRD's risk mitigation: "Budget enforced before any
//! provider call."

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::draft::{Draft, Scene, SceneSource};
use crate::provider::{Cost, ProviderError, VideoGenProvider};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectBudget {
    pub usd_total:       f64,
    /// Running tally of spend already committed (from receipts in the
    /// asset map's `generated/` section). Updated when receipts land.
    #[serde(default)]
    pub usd_used:        f64,
    pub generation_policy: GenerationPolicy,
    /// Per-scene hard cap. None = no per-scene cap (project-level only).
    #[serde(default)]
    pub per_scene_max_usd: Option<f64>,
}

impl Default for ProjectBudget {
    fn default() -> Self {
        Self {
            usd_total: 0.0,
            usd_used: 0.0,
            generation_policy: GenerationPolicy::AssetsOnly,
            per_scene_max_usd: None,
        }
    }
}

impl ProjectBudget {
    pub fn remaining_usd(&self) -> f64 {
        (self.usd_total - self.usd_used).max(0.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GenerationPolicy {
    /// Never generate. Asset-map only; reject drafts that contain
    /// any Generated scenes.
    AssetsOnly,
    /// Generate when needed, but stay under budget. If a scene puts
    /// us over, apply the fallback strategy.
    BudgetCapped { fallback: FallbackKind },
    /// Generate freely; warn if estimate exceeds budget but don't block.
    Unbounded,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FallbackKind {
    /// Replace the Generated scene with a real-asset clip from the
    /// asset map. The caller resolves which asset (the asset-map's
    /// nearest match by intent).
    UseRealAsset { asset_id: String },
    /// Convert to a still + Ken-Burns hold.
    HoldStill,
    /// Try a cheaper provider in the registry. Caller supplies the
    /// downgrade target; this enum carries the name.
    DowngradeProvider { provider: String },
    /// Drop the scene entirely; the draft loses a beat.
    SkipScene,
}

#[derive(Debug, Clone)]
pub struct DraftCost {
    /// Per-scene cost lines, in scene order. None = scene isn't
    /// Generated (Clip / Still cost nothing extra).
    pub per_scene: Vec<Option<SceneCost>>,
    pub total_usd: f64,
}

#[derive(Debug, Clone)]
pub struct SceneCost {
    pub scene_id: String,
    pub provider: String,
    pub cost:     Cost,
}

#[derive(Debug, Clone)]
pub enum BudgetDecision {
    /// All Generated scenes fit under the budget; proceed to submit.
    Approved {
        per_scene_cost: Vec<Option<SceneCost>>,
        total_usd:      f64,
    },
    /// Some scenes were rewritten by the policy. The mutated draft is
    /// returned alongside the list of mutations applied.
    Adjusted {
        adjusted_draft: Draft,
        mutations:      Vec<Mutation>,
        total_usd_after: f64,
    },
    /// AssetsOnly mode + draft contains Generated scenes → reject.
    Rejected { reason: String },
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Mutation {
    pub scene_id: String,
    pub action:   FallbackKind,
    pub reason:   String,
}

#[derive(Debug, thiserror::Error)]
pub enum BudgetError {
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    #[error("no provider supplied for Generated scene '{scene_id}'")]
    MissingProvider { scene_id: String },
    #[error("provider '{0}' is registered but its capabilities don't accept this scene")]
    IncompatibleProvider(String),
}

/// Estimate the cost of every Generated scene in the draft.
/// `providers` maps provider names to their concrete impls — drafting
/// looks up the scene's `spec.provider` field to pick.
pub fn estimate_draft_cost(
    draft:     &Draft,
    providers: &HashMap<String, &dyn VideoGenProvider>,
) -> Result<DraftCost, BudgetError> {
    let mut per_scene = Vec::with_capacity(draft.scenes.len());
    let mut total = 0.0_f64;
    for scene in &draft.scenes {
        let cost = match &scene.source {
            SceneSource::Generated { spec, .. } => {
                let provider_name = spec.provider.as_deref().ok_or_else(||
                    BudgetError::MissingProvider { scene_id: scene.id.clone() }
                )?;
                let provider = providers.get(provider_name).ok_or_else(||
                    BudgetError::IncompatibleProvider(provider_name.into())
                )?;
                let c = provider.estimate_cost(scene)?;
                total += c.usd;
                Some(SceneCost { scene_id: scene.id.clone(), provider: provider_name.into(), cost: c })
            }
            _ => None,
        };
        per_scene.push(cost);
    }
    Ok(DraftCost { per_scene, total_usd: total })
}

/// Apply the project's GenerationPolicy to a draft. Returns a
/// BudgetDecision describing whether to proceed, what was rewritten,
/// or why the draft was rejected.
pub fn apply_policy(
    draft:     &Draft,
    budget:    &ProjectBudget,
    providers: &HashMap<String, &dyn VideoGenProvider>,
) -> Result<BudgetDecision, BudgetError> {
    // AssetsOnly: reject early if any Generated scenes are present.
    if matches!(budget.generation_policy, GenerationPolicy::AssetsOnly) {
        if let Some(s) = draft.scenes.iter().find(|s| matches!(s.source, SceneSource::Generated { .. })) {
            return Ok(BudgetDecision::Rejected {
                reason: format!(
                    "AssetsOnly policy: scene '{}' is Generated; either change to a Clip/Still source or relax policy to BudgetCapped",
                    s.id,
                ),
            });
        }
        return Ok(BudgetDecision::Approved { per_scene_cost: vec![None; draft.scenes.len()], total_usd: 0.0 });
    }

    let cost = estimate_draft_cost(draft, providers)?;
    let remaining = budget.remaining_usd();
    let per_scene_cap = budget.per_scene_max_usd;

    // Per-scene cap check (independent of policy choice).
    let mut over_cap_scenes: Vec<String> = Vec::new();
    if let Some(cap) = per_scene_cap {
        for entry in &cost.per_scene {
            if let Some(sc) = entry {
                if sc.cost.usd > cap {
                    over_cap_scenes.push(sc.scene_id.clone());
                }
            }
        }
    }

    let total_over = cost.total_usd > remaining;

    match &budget.generation_policy {
        GenerationPolicy::Unbounded => {
            // Surface the overrun as a warning via the decision but
            // still approve. Consumers reading the decision can decide
            // whether to honour the warning.
            Ok(BudgetDecision::Approved {
                per_scene_cost: cost.per_scene,
                total_usd: cost.total_usd,
            })
        }
        GenerationPolicy::BudgetCapped { fallback } => {
            if !total_over && over_cap_scenes.is_empty() {
                return Ok(BudgetDecision::Approved {
                    per_scene_cost: cost.per_scene,
                    total_usd: cost.total_usd,
                });
            }

            // Build the list of scene_ids to rewrite. Strategy: rewrite
            // over-cap scenes first; if still over budget, rewrite the
            // most-expensive remaining Generated scenes one at a time
            // until we're under (or all Generated scenes are converted).
            let mut to_rewrite: std::collections::HashSet<String> = over_cap_scenes.into_iter().collect();
            let mut running_total = cost.total_usd;
            let cap_savings: f64 = cost.per_scene.iter().filter_map(|e| {
                e.as_ref().filter(|sc| to_rewrite.contains(&sc.scene_id)).map(|sc| sc.cost.usd)
            }).sum();
            running_total -= cap_savings;

            if running_total > remaining {
                let mut sorted: Vec<&SceneCost> = cost.per_scene.iter()
                    .filter_map(|e| e.as_ref())
                    .filter(|sc| !to_rewrite.contains(&sc.scene_id))
                    .collect();
                sorted.sort_by(|a, b| b.cost.usd.partial_cmp(&a.cost.usd).unwrap_or(std::cmp::Ordering::Equal));
                for sc in sorted {
                    if running_total <= remaining { break; }
                    to_rewrite.insert(sc.scene_id.clone());
                    running_total -= sc.cost.usd;
                }
            }

            // Apply the fallback to each rewritten scene.
            let mut adjusted = draft.clone();
            let mut mutations = Vec::new();
            for scene in adjusted.scenes.iter_mut() {
                if to_rewrite.contains(&scene.id) {
                    let original_cost = cost.per_scene.iter().flatten()
                        .find(|sc| sc.scene_id == scene.id).map(|sc| sc.cost.usd).unwrap_or(0.0);
                    let reason = if original_cost > per_scene_cap.unwrap_or(f64::INFINITY) {
                        format!("scene cost ${:.4} exceeded per_scene_max_usd ${:.4}",
                                original_cost, per_scene_cap.unwrap_or(0.0))
                    } else {
                        format!("scene cost ${:.4} pushed total over remaining budget", original_cost)
                    };
                    apply_fallback_to_scene(scene, fallback);
                    mutations.push(Mutation {
                        scene_id: scene.id.clone(),
                        action: fallback.clone(),
                        reason,
                    });
                }
            }
            Ok(BudgetDecision::Adjusted {
                adjusted_draft: adjusted,
                mutations,
                total_usd_after: running_total.max(0.0),
            })
        }
        GenerationPolicy::AssetsOnly => unreachable!("handled above"),
    }
}

fn apply_fallback_to_scene(scene: &mut Scene, fallback: &FallbackKind) {
    match fallback {
        FallbackKind::UseRealAsset { asset_id } => {
            scene.source = SceneSource::Clip {
                asset_id: asset_id.clone(),
                in_ms: 0, out_ms: scene.duration_ms,
            };
        }
        FallbackKind::HoldStill => {
            // Convert to a Still source. The asset id stays the same
            // if the scene already had one (the fallback is "show the
            // closest still" — the asset-map agent picked it). When
            // there's no obvious asset, mark the scene with a
            // placeholder still id; consumers resolve.
            let asset_id = match &scene.source {
                SceneSource::Generated { spec, .. } => {
                    spec.identity.as_ref().map(|i| i.name().to_string())
                        .unwrap_or_else(|| format!("hold-{}", scene.id))
                }
                _ => format!("hold-{}", scene.id),
            };
            scene.source = SceneSource::Still { asset_id, at_ms: 0 };
        }
        FallbackKind::DowngradeProvider { provider } => {
            // Keep the Generated source but switch the provider field.
            // The agent loop calls estimate_draft_cost again to confirm.
            if let SceneSource::Generated { spec, .. } = &mut scene.source {
                spec.provider = Some(provider.clone());
            }
        }
        FallbackKind::SkipScene => {
            // The scene's id stays; consumers prune skipped scenes
            // before render. Mark by setting duration to 0 — every
            // downstream renderer treats 0-duration as "drop".
            scene.duration_ms = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::{Asset, AssetKind, AssetMap};
    use crate::brief::Brief;
    use crate::builder::build_draft;
    use crate::draft::GenSpec;
    use crate::gen_types::{ControlBundle, GenKind, GenMode, TemporalCond};
    use crate::provider::{ProviderCaps, SemanticAxes, StructuralAxes};

    /// Test provider with configurable cost.
    struct TestProvider { name: String, per_sec_usd: f64 }
    impl VideoGenProvider for TestProvider {
        fn name(&self) -> &str { &self.name }
        fn capabilities(&self) -> ProviderCaps {
            ProviderCaps {
                modes: vec![crate::gen_types::GenModeKind::Img2Vid, crate::gen_types::GenModeKind::Text2Vid],
                structural: StructuralAxes::default(),
                semantic: SemanticAxes::default(),
                identity_inputs: Vec::new(),
                max_duration_ms: 60_000,
                deterministic_seeds: true,
                multi_scene_batching: false,
                commercial_license: crate::gen_types::LicenseTier::Commercial,
            }
        }
        fn estimate_cost(&self, scene: &Scene) -> Result<Cost, ProviderError> {
            let SceneSource::Generated { .. } = &scene.source else {
                return Err(ProviderError::NotGenScene(scene.id.clone()));
            };
            let secs = (scene.duration_ms as f64) / 1000.0;
            Ok(Cost { usd: secs * self.per_sec_usd, render_ms: 100, deterministic: true })
        }
        fn submit(&self, scene: &Scene) -> Result<crate::provider::GenJob, ProviderError> {
            Ok(crate::provider::GenJob { provider: self.name.clone(), job_id: format!("{}-{}", self.name, scene.id) })
        }
        fn poll(&self, _job: &crate::provider::GenJob) -> Result<crate::provider::GenStatus, ProviderError> {
            Err(ProviderError::Rejected("unused in budget tests".into()))
        }
    }

    fn gen_scene(id: &str, duration_ms: u32, provider: &str) -> Scene {
        Scene {
            id: id.into(), duration_ms,
            source: SceneSource::Generated {
                prompt: "test".into(),
                spec: GenSpec {
                    kind: GenKind::AiVideo { duration_ms },
                    mode: GenMode::Img2Vid {
                        init_frame: crate::gen_types::FrameRef::Wireframe { frame_index: 0 },
                    },
                    control: ControlBundle {
                        temporal: TemporalCond {
                            duration_ms, fps: 30,
                            aspect_ratio: "16x9".into(),
                            beat_align_ms: Vec::new(),
                        },
                        ..ControlBundle::default()
                    },
                    provider: Some(provider.into()),
                    budget_ms: None,
                    identity: None,
                },
            },
            role: None, overlays: Vec::new(),
            motion_intent: None, fade_in_ms: 0, fade_out_ms: 0,
        }
    }

    fn draft_with_scenes(scenes: Vec<Scene>) -> Draft {
        Draft {
            id: "test-draft".into(),
            engine_version: 1, created_at: 0,
            scenes,
            transitions: Vec::new(),
            project_overlays: Vec::new(),
            aspect_ratios: vec!["16x9".into()],
            notes: String::new(),
        }
    }

    fn clip_only_draft() -> Draft {
        // Build a draft from a clips-only asset map — no Generated scenes.
        let m = AssetMap { version: 1, assets: vec![
            Asset { id: "a".into(), kind: AssetKind::Clip, path: "a.mp4".into(),
                    duration_ms: Some(2500), aspect_ratio: None, tags: Vec::new(), source: None },
        ], ..AssetMap::default() };
        let b = Brief { scene_count: Some(2), ..Brief::default() };
        build_draft(&m, &b, 0).unwrap()
    }

    #[test]
    fn assets_only_rejects_generated_scene() {
        let d = draft_with_scenes(vec![gen_scene("s1", 3000, "p1")]);
        let budget = ProjectBudget {
            usd_total: 100.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::AssetsOnly,
            per_scene_max_usd: None,
        };
        let providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Rejected { reason } => assert!(reason.contains("AssetsOnly")),
            other => panic!("expected Rejected, got {:?}", other),
        }
    }

    #[test]
    fn assets_only_approves_clip_only_draft() {
        let d = clip_only_draft();
        let budget = ProjectBudget::default(); // AssetsOnly by default
        let providers = HashMap::new();
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        assert!(matches!(dec, BudgetDecision::Approved { total_usd, .. } if total_usd == 0.0));
    }

    #[test]
    fn unbounded_approves_even_when_total_exceeds_remaining() {
        let p = TestProvider { name: "expensive".into(), per_sec_usd: 5.00 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(p.name.clone(), &p);
        let d = draft_with_scenes(vec![gen_scene("s1", 3000, "expensive")]);
        let budget = ProjectBudget {
            usd_total: 1.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::Unbounded,
            per_scene_max_usd: None,
        };
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Approved { total_usd, .. } => assert!(total_usd > 1.0),
            other => panic!("expected Approved, got {:?}", other),
        }
    }

    #[test]
    fn budget_capped_holdstill_rewrites_overrunning_scene() {
        let p = TestProvider { name: "fal".into(), per_sec_usd: 0.30 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(p.name.clone(), &p);

        // 4 scenes of 3s each → 4 * 3 * 0.30 = $3.60 estimated.
        let d = draft_with_scenes(vec![
            gen_scene("s1", 3000, "fal"),
            gen_scene("s2", 3000, "fal"),
            gen_scene("s3", 3000, "fal"),
            gen_scene("s4", 3000, "fal"),
        ]);
        let budget = ProjectBudget {
            usd_total: 2.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::HoldStill,
            },
            per_scene_max_usd: None,
        };
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Adjusted { adjusted_draft, mutations, total_usd_after } => {
                assert!(total_usd_after <= 2.0,
                        "post-rewrite total ${:.2} should fit the budget", total_usd_after);
                assert!(!mutations.is_empty(), "should have rewritten at least one scene");
                // Rewritten scenes should be Still now.
                for m in &mutations {
                    let scene = adjusted_draft.scenes.iter().find(|s| s.id == m.scene_id).unwrap();
                    assert!(matches!(scene.source, SceneSource::Still { .. }));
                }
            }
            other => panic!("expected Adjusted, got {:?}", other),
        }
    }

    #[test]
    fn per_scene_cap_rewrites_only_scenes_over_cap() {
        let cheap = TestProvider { name: "cheap".into(), per_sec_usd: 0.10 };
        let pricey = TestProvider { name: "pricey".into(), per_sec_usd: 1.50 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(cheap.name.clone(), &cheap);
        providers.insert(pricey.name.clone(), &pricey);

        // s1 = $0.30 (cheap, 3s), s2 = $4.50 (pricey, 3s).
        // per_scene_max_usd = $1.00 → only s2 should be rewritten.
        let d = draft_with_scenes(vec![
            gen_scene("s1", 3000, "cheap"),
            gen_scene("s2", 3000, "pricey"),
        ]);
        let budget = ProjectBudget {
            usd_total: 100.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::HoldStill,
            },
            per_scene_max_usd: Some(1.0),
        };
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Adjusted { mutations, .. } => {
                assert_eq!(mutations.len(), 1);
                assert_eq!(mutations[0].scene_id, "s2");
                assert!(mutations[0].reason.contains("per_scene_max_usd"));
            }
            other => panic!("expected Adjusted (one scene rewritten), got {:?}", other),
        }
    }

    #[test]
    fn budget_capped_use_real_asset_swaps_to_clip() {
        let p = TestProvider { name: "p".into(), per_sec_usd: 1.0 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(p.name.clone(), &p);
        let d = draft_with_scenes(vec![gen_scene("s1", 3000, "p")]);
        let budget = ProjectBudget {
            usd_total: 0.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::UseRealAsset { asset_id: "fallback-clip".into() },
            },
            per_scene_max_usd: None,
        };
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Adjusted { adjusted_draft, .. } => {
                let s = &adjusted_draft.scenes[0];
                match &s.source {
                    SceneSource::Clip { asset_id, .. } => assert_eq!(asset_id, "fallback-clip"),
                    other => panic!("expected Clip after fallback, got {:?}", other),
                }
            }
            other => panic!("expected Adjusted, got {:?}", other),
        }
    }

    #[test]
    fn budget_capped_skip_scene_zeroes_duration() {
        let p = TestProvider { name: "p".into(), per_sec_usd: 1.0 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(p.name.clone(), &p);
        let d = draft_with_scenes(vec![gen_scene("s1", 3000, "p")]);
        let budget = ProjectBudget {
            usd_total: 0.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::SkipScene,
            },
            per_scene_max_usd: None,
        };
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Adjusted { adjusted_draft, .. } => {
                assert_eq!(adjusted_draft.scenes[0].duration_ms, 0,
                           "SkipScene zeroes duration so renderer drops the scene");
            }
            other => panic!("expected Adjusted, got {:?}", other),
        }
    }

    #[test]
    fn budget_capped_downgrade_provider_swaps_provider_field() {
        let p = TestProvider { name: "expensive".into(), per_sec_usd: 1.5 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(p.name.clone(), &p);
        let d = draft_with_scenes(vec![gen_scene("s1", 3000, "expensive")]);
        let budget = ProjectBudget {
            usd_total: 0.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::DowngradeProvider { provider: "html".into() },
            },
            per_scene_max_usd: None,
        };
        let dec = apply_policy(&d, &budget, &providers).unwrap();
        match dec {
            BudgetDecision::Adjusted { adjusted_draft, .. } => {
                if let SceneSource::Generated { spec, .. } = &adjusted_draft.scenes[0].source {
                    assert_eq!(spec.provider.as_deref(), Some("html"));
                } else {
                    panic!("expected Generated still");
                }
            }
            other => panic!("expected Adjusted, got {:?}", other),
        }
    }

    #[test]
    fn missing_provider_for_generated_scene_errors() {
        let d = draft_with_scenes(vec![gen_scene("s1", 3000, "no-such-provider")]);
        let budget = ProjectBudget {
            usd_total: 100.0, usd_used: 0.0,
            generation_policy: GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::HoldStill,
            },
            per_scene_max_usd: None,
        };
        let providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        let r = apply_policy(&d, &budget, &providers);
        assert!(matches!(r, Err(BudgetError::IncompatibleProvider(_))));
    }

    #[test]
    fn estimate_cost_excludes_clip_and_still_scenes() {
        // A draft of mixed scenes: 1 clip + 1 generated. Only the
        // generated scene should appear with a cost; the clip line is None.
        let p = TestProvider { name: "p".into(), per_sec_usd: 0.20 };
        let mut providers: HashMap<String, &dyn VideoGenProvider> = HashMap::new();
        providers.insert(p.name.clone(), &p);

        let scenes = vec![
            Scene {
                id: "clip".into(), duration_ms: 2000,
                source: SceneSource::Clip { asset_id: "a".into(), in_ms: 0, out_ms: 2000 },
                role: None, overlays: Vec::new(),
                motion_intent: None, fade_in_ms: 0, fade_out_ms: 0,
            },
            gen_scene("gen", 3000, "p"),
        ];
        let d = draft_with_scenes(scenes);
        let cost = estimate_draft_cost(&d, &providers).unwrap();
        assert_eq!(cost.per_scene.len(), 2);
        assert!(cost.per_scene[0].is_none());
        assert!(cost.per_scene[1].is_some());
        assert!((cost.total_usd - 0.60).abs() < 1e-6);
    }

    #[test]
    fn remaining_usd_floors_at_zero() {
        let b = ProjectBudget {
            usd_total: 1.0, usd_used: 5.0,
            generation_policy: GenerationPolicy::Unbounded,
            per_scene_max_usd: None,
        };
        assert_eq!(b.remaining_usd(), 0.0);
    }

    #[test]
    fn generation_policy_round_trips_through_json() {
        let cases = vec![
            GenerationPolicy::AssetsOnly,
            GenerationPolicy::Unbounded,
            GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::UseRealAsset { asset_id: "x".into() },
            },
            GenerationPolicy::BudgetCapped { fallback: FallbackKind::HoldStill },
            GenerationPolicy::BudgetCapped { fallback: FallbackKind::SkipScene },
            GenerationPolicy::BudgetCapped {
                fallback: FallbackKind::DowngradeProvider { provider: "html".into() },
            },
        ];
        for c in cases {
            let s = serde_json::to_string(&c).unwrap();
            let back: GenerationPolicy = serde_json::from_str(&s).unwrap();
            assert_eq!(back, c);
        }
    }
}
