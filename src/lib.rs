//! Gamut: ColorWave's unified video planning and understanding surface.
//!
//! This crate is the public package boundary for the agent/video loop.
//! The implementation crates remain physically split so deterministic
//! compose/draft/motion tests do not always compile the native ML
//! runtime, but callers should import Gamut first and treat compose,
//! draft, motion, and VSL as one subsystem.

pub mod compose {
    pub use colorwave_compose::*;
}

pub mod draft {
    pub use colorwave_draft::*;
}

pub mod motion {
    pub use colorwave_motion::*;
}

pub mod cw_xml {
    pub use ::cw_xml::*;
}

#[cfg(feature = "native-vsl")]
pub mod vsl {
    pub use ::vsl::*;
}

pub mod env {
    use std::path::{Path, PathBuf};

    /// Prefer the explicit fal.ai key name used by root `.env`, while
    /// preserving `FAL_KEY` for older callers.
    pub fn fal_api_key() -> Option<String> {
        first_nonempty([
            std::env::var("FAL_API_KEY").ok(),
            std::env::var("FAL_KEY").ok(),
        ])
    }

    pub fn fal_api_key_present() -> bool {
        fal_api_key().is_some()
    }

    /// Load only missing env vars from the repo-root `.env` if present.
    /// This is intentionally tiny and dependency-free so evals/tests can
    /// use root `.env` without dragging dotenv loading into every crate.
    pub fn load_root_dotenv(start: impl AsRef<Path>) -> std::io::Result<Option<PathBuf>> {
        let Some(path) = find_root_dotenv(start.as_ref()) else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&path)?;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            if key.is_empty() || std::env::var_os(key).is_some() {
                continue;
            }
            let value = value.trim().trim_matches('"').trim_matches('\'');
            std::env::set_var(key, value);
        }
        Ok(Some(path))
    }

    fn find_root_dotenv(start: &Path) -> Option<PathBuf> {
        let mut cur = if start.is_file() {
            start.parent()?.to_path_buf()
        } else {
            start.to_path_buf()
        };
        loop {
            let candidate = cur.join(".env");
            if candidate.is_file() {
                return Some(candidate);
            }
            if !cur.pop() {
                return None;
            }
        }
    }

    fn first_nonempty(values: impl IntoIterator<Item = Option<String>>) -> Option<String> {
        values
            .into_iter()
            .flatten()
            .map(|v| v.trim().to_string())
            .find(|v| !v.is_empty())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn load_root_dotenv_reads_from_ancestor_without_overwriting_existing() {
            let tmp = tempfile::tempdir().unwrap();
            let nested = tmp.path().join("a/b/c");
            std::fs::create_dir_all(&nested).unwrap();
            std::fs::write(
                tmp.path().join(".env"),
                "GAMUT_DOTENV_TEST_KEY=from-root\nGAMUT_DOTENV_KEEP=from-root\n",
            )
            .unwrap();

            std::env::remove_var("GAMUT_DOTENV_TEST_KEY");
            std::env::set_var("GAMUT_DOTENV_KEEP", "already-set");

            let loaded = load_root_dotenv(&nested).unwrap().unwrap();
            assert_eq!(loaded, tmp.path().join(".env"));
            assert_eq!(
                std::env::var("GAMUT_DOTENV_TEST_KEY").as_deref(),
                Ok("from-root")
            );
            assert_eq!(
                std::env::var("GAMUT_DOTENV_KEEP").as_deref(),
                Ok("already-set")
            );

            std::env::remove_var("GAMUT_DOTENV_TEST_KEY");
            std::env::remove_var("GAMUT_DOTENV_KEEP");
        }

        #[test]
        fn fal_api_key_prefers_fal_api_key_then_legacy_fal_key() {
            let prev_api = std::env::var("FAL_API_KEY").ok();
            let prev_legacy = std::env::var("FAL_KEY").ok();
            std::env::remove_var("FAL_API_KEY");
            std::env::set_var("FAL_KEY", "legacy");
            assert_eq!(fal_api_key().as_deref(), Some("legacy"));

            std::env::set_var("FAL_API_KEY", "primary");
            assert_eq!(fal_api_key().as_deref(), Some("primary"));

            match prev_api {
                Some(v) => std::env::set_var("FAL_API_KEY", v),
                None => std::env::remove_var("FAL_API_KEY"),
            }
            match prev_legacy {
                Some(v) => std::env::set_var("FAL_KEY", v),
                None => std::env::remove_var("FAL_KEY"),
            }
        }
    }
}

pub mod planning {
    use serde::{Deserialize, Serialize};

    use colorwave_compose::test_runner::{CompositionalTest, TestKind};
    use colorwave_compose::transitions::Transition;
    use colorwave_compose::{digest::CompositionalDigest, frame::AspectRatio, stage::StageMap};
    use colorwave_draft::consumers::{
        reframe::{plan_crop_with_vsl, CropPlan, ReframeRequest, VslReframeSubject},
        review::{review_clip, ReviewReport},
        thumbnail::{
            pick_thumbnail, pick_thumbnail_with_vsl, ThumbnailCandidate, ThumbnailError,
            ThumbnailScoreWeights, VslThumbnailFrame, VslThumbnailWeights,
        },
    };
    use colorwave_draft::draft::{Draft, NormRect, OverlaySpec};
    use colorwave_motion::Motion;

    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    pub struct VslPlanningContext {
        #[serde(default)]
        pub thumbnail_frames: Vec<VslThumbnailFrame>,
        #[serde(default)]
        pub reframe_subjects: Vec<VslReframeSubject>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ReframeDecision {
        pub baseline: Option<CropPlan>,
        pub with_vsl: CropPlan,
        #[serde(default)]
        pub vsl_subject_used: Option<VslReframeSubject>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DepthBand {
        pub label: String,
        pub rect: NormRect,
        /// 0 is nearest foreground, 1 is far background.
        pub depth_norm: f32,
        #[serde(default)]
        pub protected: bool,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct OverlayCandidate {
        pub id: String,
        pub placement: String,
        pub rect: NormRect,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DepthOverlayScore {
        pub candidate: OverlayCandidate,
        pub foreground_occlusion_risk: f32,
        pub background_affinity: f32,
        pub total_risk: f32,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct DepthOverlayDecision {
        pub selected: DepthOverlayScore,
        pub candidates: Vec<DepthOverlayScore>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct OcrTextBox {
        pub text: String,
        pub rect: NormRect,
        pub confidence: f32,
        #[serde(default)]
        pub protected: bool,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct OcrOverlayScore {
        pub candidate: OverlayCandidate,
        pub ocr_overlap_ratio: f32,
        pub covered_text: Vec<String>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct OcrOverlayDecision {
        pub selected: OcrOverlayScore,
        pub candidates: Vec<OcrOverlayScore>,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SegmentationMask {
        pub label: String,
        pub rect: NormRect,
        #[serde(default = "default_mask_weight")]
        pub weight: f32,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct CropCandidate {
        pub id: String,
        pub crop: NormRect,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SegmentationCropScore {
        pub candidate: CropCandidate,
        pub subject_mask_visible_area: f32,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct SegmentationCropDecision {
        pub selected: SegmentationCropScore,
        pub candidates: Vec<SegmentationCropScore>,
    }

    fn default_mask_weight() -> f32 {
        1.0
    }

    pub fn choose_thumbnail(
        digests: &[CompositionalDigest],
        ctx: &VslPlanningContext,
    ) -> Result<ThumbnailCandidate, ThumbnailError> {
        let weights = ThumbnailScoreWeights::default();
        if ctx.thumbnail_frames.is_empty() {
            pick_thumbnail(digests, &weights)
        } else {
            pick_thumbnail_with_vsl(
                digests,
                &ctx.thumbnail_frames,
                &weights,
                &VslThumbnailWeights::default(),
            )
        }
    }

    pub fn plan_reframe(
        request: &ReframeRequest,
        stage: &StageMap,
        ctx: &VslPlanningContext,
    ) -> ReframeDecision {
        let baseline = if ctx.reframe_subjects.is_empty() {
            None
        } else {
            Some(colorwave_draft::consumers::reframe::plan_crop(
                request, stage,
            ))
        };
        let (with_vsl, vsl_subject_used) =
            plan_crop_with_vsl(request, stage, &ctx.reframe_subjects);
        ReframeDecision {
            baseline,
            with_vsl,
            vsl_subject_used,
        }
    }

    pub fn subject_norm_for_placement(ctx: &VslPlanningContext) -> Option<(f32, f32)> {
        colorwave_draft::consumers::reframe::choose_vsl_subject(&ctx.reframe_subjects)
            .map(|s| s.subject_norm)
    }

    pub fn choose_depth_aware_overlay(
        candidates: &[OverlayCandidate],
        depth_bands: &[DepthBand],
    ) -> Option<DepthOverlayDecision> {
        let mut scored: Vec<DepthOverlayScore> = candidates
            .iter()
            .cloned()
            .map(|candidate| score_depth_overlay(candidate, depth_bands))
            .collect();
        scored.sort_by(|a, b| {
            a.total_risk
                .total_cmp(&b.total_risk)
                .then_with(|| b.background_affinity.total_cmp(&a.background_affinity))
                .then_with(|| a.candidate.id.cmp(&b.candidate.id))
        });
        let selected = scored.first()?.clone();
        Some(DepthOverlayDecision {
            selected,
            candidates: scored,
        })
    }

    pub fn score_depth_overlay(
        candidate: OverlayCandidate,
        depth_bands: &[DepthBand],
    ) -> DepthOverlayScore {
        let mut foreground_occlusion_risk = 0.0_f32;
        let mut background_affinity = 0.0_f32;
        for band in depth_bands {
            let overlap = rect_overlap_ratio(candidate.rect, band.rect);
            if band.protected {
                let near_weight = 1.0 - band.depth_norm.clamp(0.0, 1.0);
                foreground_occlusion_risk += overlap * near_weight;
            } else {
                background_affinity += overlap * band.depth_norm.clamp(0.0, 1.0);
            }
        }
        let foreground_occlusion_risk = foreground_occlusion_risk.clamp(0.0, 1.0);
        let background_affinity = background_affinity.clamp(0.0, 1.0);
        DepthOverlayScore {
            candidate,
            foreground_occlusion_risk,
            background_affinity,
            total_risk: (foreground_occlusion_risk - background_affinity * 0.15).max(0.0),
        }
    }

    fn rect_overlap_ratio(a: NormRect, b: NormRect) -> f32 {
        let x0 = a.x.max(b.x);
        let y0 = a.y.max(b.y);
        let x1 = (a.x + a.w).min(b.x + b.w);
        let y1 = (a.y + a.h).min(b.y + b.h);
        let overlap_w = (x1 - x0).max(0.0);
        let overlap_h = (y1 - y0).max(0.0);
        let area = (a.w * a.h).max(f32::EPSILON);
        (overlap_w * overlap_h / area).clamp(0.0, 1.0)
    }

    pub fn choose_ocr_aware_overlay(
        candidates: &[OverlayCandidate],
        ocr_boxes: &[OcrTextBox],
    ) -> Option<OcrOverlayDecision> {
        let mut scored: Vec<OcrOverlayScore> = candidates
            .iter()
            .cloned()
            .map(|candidate| score_ocr_overlay(candidate, ocr_boxes))
            .collect();
        scored.sort_by(|a, b| {
            a.ocr_overlap_ratio
                .total_cmp(&b.ocr_overlap_ratio)
                .then_with(|| a.candidate.id.cmp(&b.candidate.id))
        });
        let selected = scored.first()?.clone();
        Some(OcrOverlayDecision {
            selected,
            candidates: scored,
        })
    }

    pub fn score_ocr_overlay(
        candidate: OverlayCandidate,
        ocr_boxes: &[OcrTextBox],
    ) -> OcrOverlayScore {
        let mut ocr_overlap_ratio = 0.0_f32;
        let mut covered_text = Vec::new();
        for text_box in ocr_boxes.iter().filter(|text_box| text_box.protected) {
            let overlap = rect_overlap_ratio(candidate.rect, text_box.rect)
                * text_box.confidence.clamp(0.0, 1.0);
            if overlap > 0.0 {
                ocr_overlap_ratio += overlap;
                covered_text.push(text_box.text.clone());
            }
        }
        OcrOverlayScore {
            candidate,
            ocr_overlap_ratio: ocr_overlap_ratio.clamp(0.0, 1.0),
            covered_text,
        }
    }

    pub fn choose_segmentation_crop(
        candidates: &[CropCandidate],
        masks: &[SegmentationMask],
    ) -> Option<SegmentationCropDecision> {
        let mut scored: Vec<SegmentationCropScore> = candidates
            .iter()
            .cloned()
            .map(|candidate| score_segmentation_crop(candidate, masks))
            .collect();
        scored.sort_by(|a, b| {
            b.subject_mask_visible_area
                .total_cmp(&a.subject_mask_visible_area)
                .then_with(|| a.candidate.id.cmp(&b.candidate.id))
        });
        let selected = scored.first()?.clone();
        Some(SegmentationCropDecision {
            selected,
            candidates: scored,
        })
    }

    pub fn score_segmentation_crop(
        candidate: CropCandidate,
        masks: &[SegmentationMask],
    ) -> SegmentationCropScore {
        let total_weight: f32 = masks.iter().map(|mask| mask.weight.max(0.0)).sum();
        if total_weight <= f32::EPSILON {
            return SegmentationCropScore {
                candidate,
                subject_mask_visible_area: 0.0,
            };
        }
        let visible = masks
            .iter()
            .map(|mask| rect_coverage_ratio(candidate.crop, mask.rect) * mask.weight.max(0.0))
            .sum::<f32>()
            / total_weight;
        SegmentationCropScore {
            candidate,
            subject_mask_visible_area: visible.clamp(0.0, 1.0),
        }
    }

    fn rect_coverage_ratio(container: NormRect, subject: NormRect) -> f32 {
        let x0 = container.x.max(subject.x);
        let y0 = container.y.max(subject.y);
        let x1 = (container.x + container.w).min(subject.x + subject.w);
        let y1 = (container.y + container.h).min(subject.y + subject.h);
        let overlap_w = (x1 - x0).max(0.0);
        let overlap_h = (y1 - y0).max(0.0);
        let subject_area = (subject.w * subject.h).max(f32::EPSILON);
        (overlap_w * overlap_h / subject_area).clamp(0.0, 1.0)
    }

    /// Apply parsed MOTION.md guidance to a deterministic draft.
    ///
    /// This preserves scene order, sources, and durations while making style
    /// guidance concrete enough for renderers and eval artifacts to observe.
    pub fn apply_motion_guidance(draft: &mut Draft, motion: &Motion) {
        let style = motion.style_named().unwrap_or("motion");
        let pacing = motion.pacing_default().unwrap_or("default");
        let transition_default = motion
            .transitions_default()
            .and_then(transition_from_motion_name);

        if let Some(kind) = transition_default {
            for transition in draft.transitions.iter_mut().skip(1) {
                transition.kind = kind;
                transition.duration_ms = transition_duration_ms(kind);
            }
        }

        for scene in &mut draft.scenes {
            scene.motion_intent = Some(format!("{style}:{pacing}"));
        }

        if let Some(position) = motion
            .get("captions.position")
            .and_then(|value| value.as_str())
        {
            let kind = format!("caption_{position}");
            if !draft
                .project_overlays
                .iter()
                .any(|overlay| overlay.kind == kind)
            {
                draft.project_overlays.push(OverlaySpec {
                    kind,
                    rect: caption_rect(position),
                    payload: serde_json::json!({
                        "source": "motion_md",
                        "position": position,
                        "style": style,
                        "pacing": pacing,
                    }),
                });
            }
        }

        draft.notes.push_str(&format!(
            "- motion guidance: style={style}, pacing={pacing}, transition={:?}\n",
            transition_default
        ));
    }

    fn transition_from_motion_name(name: &str) -> Option<Transition> {
        match name.trim().to_ascii_lowercase().as_str() {
            "hard_cut" | "hardcut" | "cut" => Some(Transition::HardCut),
            "cut_on_action" | "cutonaction" => Some(Transition::CutOnAction),
            "match_cut" | "matchcut" => Some(Transition::MatchCut),
            "dissolve" | "crossfade" | "cross_fade" => Some(Transition::Dissolve),
            "j_cut" | "jcut" => Some(Transition::JCut),
            "l_cut" | "lcut" => Some(Transition::LCut),
            "hold" => Some(Transition::Hold),
            "whip_pan" | "whippan" => Some(Transition::WhipPan),
            _ => None,
        }
    }

    fn transition_duration_ms(kind: Transition) -> u32 {
        match kind {
            Transition::HardCut | Transition::CutOnAction | Transition::MatchCut => 0,
            Transition::Dissolve => 250,
            Transition::JCut | Transition::LCut => 320,
            Transition::Hold => 500,
            Transition::WhipPan => 180,
        }
    }

    fn caption_rect(position: &str) -> NormRect {
        match position {
            "upper_third" => NormRect::new(0.18, 0.10, 0.64, 0.14),
            "center" => NormRect::new(0.18, 0.43, 0.64, 0.14),
            _ => NormRect::new(0.18, 0.72, 0.64, 0.14),
        }
    }

    pub fn review_subject_prominence(digest: &CompositionalDigest, floor: f32) -> ReviewReport {
        let test = CompositionalTest {
            name: "agent:vsl_subject_prominence_floor".into(),
            kind: TestKind::AgentAuthored,
            predicate: Box::new(move |d| {
                if d.scores.subject_prominence >= floor {
                    Ok(())
                } else {
                    Err(format!(
                        "subject prominence {:.2} below VSL-informed floor {:.2}",
                        d.scores.subject_prominence, floor,
                    ))
                }
            }),
        };
        review_clip(digest, &[test])
    }

    pub fn reframe_request_16x9_to_9x16(source_w: u32, source_h: u32) -> ReframeRequest {
        ReframeRequest {
            source_w,
            source_h,
            source_ar: AspectRatio::R16x9,
            target_ar: AspectRatio::R9x16,
            subject_norm_override: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::planning::*;
    use colorwave_compose::transitions::Transition;
    use colorwave_compose::{frame::AspectRatio, stage::StageMap};
    use colorwave_draft::consumers::reframe::VslReframeSubject;
    use colorwave_draft::draft::{Draft, NormRect, Scene, SceneSource, TransitionSpec};

    #[test]
    fn unified_reframe_surface_uses_vsl_subjects() {
        let ctx = VslPlanningContext {
            reframe_subjects: vec![VslReframeSubject {
                frame_index: 2,
                timestamp_ms: Some(80),
                subject_norm: (0.85, 0.5),
                confidence: Some(0.92),
                bbox_area: Some(0.2),
                motion_magnitude: Some(2.0),
            }],
            ..Default::default()
        };
        let req = reframe_request_16x9_to_9x16(192, 108);
        let decision = plan_reframe(&req, &StageMap::empty(3, 3), &ctx);
        assert!(decision.baseline.unwrap().rect.x < 80);
        assert!(decision.with_vsl.rect.x > 120);
        assert_eq!(decision.with_vsl.planner_version, 3);
        assert_eq!(decision.vsl_subject_used.unwrap().frame_index, 2);
        assert_eq!(req.target_ar, AspectRatio::R9x16);
    }

    #[test]
    fn motion_guidance_materializes_transition_intent_and_caption_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("MOTION.md");
        std::fs::write(
            &path,
            r#"---
style:
  named: swiss_pulse
pacing:
  default: medium
captions:
  position: lower_third
transitions:
  default: match_cut
---
"#,
        )
        .unwrap();
        let motion = colorwave_motion::Motion::from_file(&path).unwrap();
        let mut draft = Draft {
            id: "draft-test".into(),
            engine_version: 1,
            created_at: 0,
            scenes: vec![scene("scene-01"), scene("scene-02"), scene("scene-03")],
            transitions: vec![
                TransitionSpec {
                    kind: Transition::HardCut,
                    duration_ms: 0,
                },
                TransitionSpec {
                    kind: Transition::Dissolve,
                    duration_ms: 250,
                },
                TransitionSpec {
                    kind: Transition::Dissolve,
                    duration_ms: 250,
                },
            ],
            project_overlays: Vec::new(),
            aspect_ratios: vec!["16x9".into()],
            notes: String::new(),
        };

        apply_motion_guidance(&mut draft, &motion);

        assert_eq!(draft.transitions[0].kind, Transition::HardCut);
        assert_eq!(draft.transitions[1].kind, Transition::MatchCut);
        assert_eq!(draft.transitions[2].kind, Transition::MatchCut);
        assert!(draft
            .scenes
            .iter()
            .all(|scene| scene.motion_intent.as_deref() == Some("swiss_pulse:medium")));
        assert_eq!(draft.project_overlays[0].kind, "caption_lower_third");
        assert!(draft.notes.contains("motion guidance"));
    }

    #[test]
    fn depth_overlay_scoring_avoids_protected_foreground_band() {
        let bands = vec![
            DepthBand {
                label: "near_foreground".into(),
                rect: NormRect::new(0.25, 0.55, 0.50, 0.28),
                depth_norm: 0.16,
                protected: true,
            },
            DepthBand {
                label: "far_upper_right".into(),
                rect: NormRect::new(0.66, 0.08, 0.26, 0.20),
                depth_norm: 0.92,
                protected: false,
            },
        ];
        let candidates = vec![
            OverlayCandidate {
                id: "baseline".into(),
                placement: "lower_center".into(),
                rect: NormRect::new(0.28, 0.57, 0.44, 0.22),
            },
            OverlayCandidate {
                id: "depth".into(),
                placement: "upper_right_background".into(),
                rect: NormRect::new(0.68, 0.10, 0.22, 0.16),
            },
        ];

        let decision = choose_depth_aware_overlay(&candidates, &bands).unwrap();

        assert_eq!(
            decision.selected.candidate.placement,
            "upper_right_background"
        );
        let baseline = decision
            .candidates
            .iter()
            .find(|score| score.candidate.id == "baseline")
            .unwrap();
        assert!(baseline.foreground_occlusion_risk > 0.80);
        assert!(decision.selected.foreground_occlusion_risk < 0.05);
        assert!(decision.selected.background_affinity > 0.70);
    }

    #[test]
    fn ocr_overlay_scoring_avoids_protected_text_boxes() {
        let boxes = vec![OcrTextBox {
            text: "20% OFF".into(),
            rect: NormRect::new(0.16, 0.65, 0.62, 0.16),
            confidence: 1.0,
            protected: true,
        }];
        let candidates = vec![
            OverlayCandidate {
                id: "baseline".into(),
                placement: "lower_third".into(),
                rect: NormRect::new(0.12, 0.65, 0.76, 0.18),
            },
            OverlayCandidate {
                id: "ocr".into(),
                placement: "upper_third".into(),
                rect: NormRect::new(0.12, 0.12, 0.76, 0.18),
            },
        ];

        let decision = choose_ocr_aware_overlay(&candidates, &boxes).unwrap();

        assert_eq!(decision.selected.candidate.placement, "upper_third");
        assert_eq!(decision.selected.ocr_overlap_ratio, 0.0);
        let baseline = decision
            .candidates
            .iter()
            .find(|score| score.candidate.id == "baseline")
            .unwrap();
        assert!(baseline.ocr_overlap_ratio > 0.70);
        assert_eq!(baseline.covered_text, vec!["20% OFF"]);
    }

    #[test]
    fn segmentation_crop_scoring_preserves_subject_mask() {
        let masks = vec![SegmentationMask {
            label: "primary_subject".into(),
            rect: NormRect::new(0.48, 0.0, 0.36, 1.0),
            weight: 1.0,
        }];
        let candidates = vec![
            CropCandidate {
                id: "baseline".into(),
                crop: NormRect::new(0.31, 0.0, 0.38, 1.0),
            },
            CropCandidate {
                id: "segmentation".into(),
                crop: NormRect::new(0.49, 0.0, 0.38, 1.0),
            },
        ];

        let decision = choose_segmentation_crop(&candidates, &masks).unwrap();

        assert_eq!(decision.selected.candidate.id, "segmentation");
        assert!(decision.selected.subject_mask_visible_area > 0.95);
        let baseline = decision
            .candidates
            .iter()
            .find(|score| score.candidate.id == "baseline")
            .unwrap();
        assert!(baseline.subject_mask_visible_area < 0.60);
    }

    fn scene(id: &str) -> Scene {
        Scene {
            id: id.into(),
            duration_ms: 1000,
            source: SceneSource::Generated {
                prompt: id.into(),
                spec: Default::default(),
            },
            role: None,
            overlays: Vec::new(),
            motion_intent: None,
            fade_in_ms: 0,
            fade_out_ms: 0,
        }
    }
}
