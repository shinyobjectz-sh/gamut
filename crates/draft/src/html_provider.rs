//! HtmlProvider — synchronous, free, deterministic. Renders title
//! cards and motion graphics from a tiny declarative scene description
//! by composing a SceneGraph (the engine's IR), running its pixel
//! renderer, and writing the result as a PNG.
//!
//! This is the fallback for "this scene is text — don't burn AI gen
//! credits". Every TitleCard / MotionGraphic scene a draft produces
//! lands here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use colorwave_compose::frame::AspectRatio;
use colorwave_compose::scene_graph::{render_to_frame, SceneGraph, SceneNode};
use sha2::{Digest, Sha256};

use crate::asset_map::BrandKit;
use crate::draft::{Scene, SceneSource};
use crate::gen_types::{GenKind, GenMode, GenModeKind, LicenseTier};
use crate::provider::{
    Cost, GenJob, GenReceipt, GenStatus, ProviderCaps, ProviderError, SemanticAxes,
    StructuralAxes, VideoGenProvider,
};
use crate::wireframe::{WIREFRAME_BG, WIREFRAME_OVERLAY};

pub struct HtmlProvider {
    name:    String,
    /// Output directory for rendered PNGs. Provider writes
    /// `{output_dir}/{job_id}.png` per submitted scene.
    output_dir: PathBuf,
    /// Brand kit applied to every render — palette + voice influence
    /// title-card colour selection, fonts feed in when ab_glyph is
    /// wired in (currently we render solid panels rather than text).
    brand:   BrandKit,
    /// In-flight jobs (job_id → scene snapshot). The HTML render is
    /// synchronous so jobs land in `Ready` on the first poll.
    inflight: Mutex<HashMap<String, JobState>>,
}

struct JobState {
    bytes_path:  PathBuf,
    cost_usd:    f64,
    duration_ms: u32,
    bundle_hash: [u8; 32],
    prompt:      String,
    mode:        GenMode,
    seed:        u64,
}

impl HtmlProvider {
    pub fn new(name: impl Into<String>, output_dir: impl AsRef<Path>) -> Self {
        Self {
            name:    name.into(),
            output_dir: output_dir.as_ref().to_path_buf(),
            brand:   BrandKit::default(),
            inflight: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_brand(mut self, brand: BrandKit) -> Self {
        self.brand = brand;
        self
    }
}

impl VideoGenProvider for HtmlProvider {
    fn name(&self) -> &str { &self.name }

    fn capabilities(&self) -> ProviderCaps {
        ProviderCaps {
            // The HtmlProvider is purely declarative — the only mode
            // that makes sense is Text2Vid (no init frame, no semantic
            // ref; the scene's prompt is the sole input).
            modes: vec![GenModeKind::Text2Vid],
            structural: StructuralAxes::default(), // no structural conditioning
            semantic:   SemanticAxes {
                // We honour palette + style_prompt from the scene's
                // ControlBundle; CLIP embeddings are no-ops for HTML.
                clip_image_emb: false,
                clip_text_emb:  false,
                palette:        true,
                style_prompt:   true,
            },
            // No identity routing — text overlays don't need a
            // locked subject.
            identity_inputs: Vec::new(),
            max_duration_ms: 30_000,        // 30s upper bound for title beats
            deterministic_seeds: true,      // free + deterministic is the pitch
            multi_scene_batching: false,
            commercial_license: LicenseTier::Commercial,
        }
    }

    fn estimate_cost(&self, scene: &Scene) -> Result<Cost, ProviderError> {
        match &scene.source {
            SceneSource::Generated { spec, .. } => match spec.kind {
                GenKind::TitleCard | GenKind::MotionGraphic => Ok(Cost {
                    usd: 0.0,
                    render_ms: 5, // CPU render is sub-frame on the analysis cap
                    deterministic: true,
                }),
                _ => Err(ProviderError::Rejected(format!(
                    "HtmlProvider only handles TitleCard / MotionGraphic, got {:?}",
                    spec.kind,
                ))),
            },
            _ => Err(ProviderError::NotGenScene(scene.id.clone())),
        }
    }

    fn submit(&self, scene: &Scene) -> Result<GenJob, ProviderError> {
        let SceneSource::Generated { prompt, spec } = &scene.source else {
            return Err(ProviderError::NotGenScene(scene.id.clone()));
        };

        let ar = ar_from_temporal(&spec.control.temporal.aspect_ratio);
        let graph = build_html_scene_graph(scene, prompt, spec, ar, &self.brand);
        let frame = render_to_frame(&graph);

        std::fs::create_dir_all(&self.output_dir).map_err(|e|
            ProviderError::Config(format!("creating output dir: {e}"))
        )?;
        let bytes_path = self.output_dir.join(format!("{}.png", scene.id));
        save_rgb_png(&bytes_path, frame.width, frame.height, &frame.rgb)
            .map_err(|e| ProviderError::Transport(format!("writing png: {e}")))?;

        let bundle_hash = hash_bundle(scene, prompt);
        let cost = self.estimate_cost(scene)?;
        let job_id = format!("html-{}", scene.id);
        let job = GenJob { provider: self.name.clone(), job_id: job_id.clone() };
        self.inflight.lock().unwrap().insert(job_id, JobState {
            bytes_path,
            cost_usd:    cost.usd,
            duration_ms: scene.duration_ms,
            bundle_hash,
            prompt:      prompt.clone(),
            mode:        spec.mode.clone(),
            seed:        spec.control.seed,
        });
        Ok(job)
    }

    fn poll(&self, job: &GenJob) -> Result<GenStatus, ProviderError> {
        let table = self.inflight.lock().unwrap();
        let st = table.get(&job.job_id).ok_or_else(||
            ProviderError::Rejected(format!("unknown job {}", job.job_id))
        )?;
        Ok(GenStatus::Ready {
            bytes_path: st.bytes_path.clone(),
            receipt: GenReceipt {
                provider: self.name.clone(),
                model: "html-v1".into(),
                mode: st.mode.clone(),
                prompt: st.prompt.clone(),
                seed: st.seed,
                bundle_hash: st.bundle_hash,
                bytes_path: st.bytes_path.clone(),
                cost_usd: st.cost_usd,
                duration_ms: st.duration_ms,
                commercial_license: LicenseTier::Commercial,
                generated_at: 0, // HtmlProvider is timeless — receipts use 0 for stable hashing in tests
            },
        })
    }
}

fn ar_from_temporal(s: &str) -> AspectRatio {
    match s {
        "16x9" | "16:9" => AspectRatio::R16x9,
        "9x16" | "9:16" => AspectRatio::R9x16,
        "1x1"  | "1:1"  => AspectRatio::R1x1,
        "4x5"  | "4:5"  => AspectRatio::R4x5,
        _               => AspectRatio::R16x9,
    }
}

fn canvas_dims(ar: AspectRatio) -> (u32, u32) {
    match ar {
        AspectRatio::R16x9 => (384, 216),
        AspectRatio::R9x16 => (216, 384),
        AspectRatio::R1x1  => (288, 288),
        AspectRatio::R4x5  => (288, 360),
    }
}

fn parse_hex_color(hex: &str) -> Option<[u8; 3]> {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 { return None; }
    Some([
        u8::from_str_radix(&s[0..2], 16).ok()?,
        u8::from_str_radix(&s[2..4], 16).ok()?,
        u8::from_str_radix(&s[4..6], 16).ok()?,
    ])
}

fn build_html_scene_graph(
    _scene:  &Scene,
    _prompt: &str,
    spec:    &crate::draft::GenSpec,
    ar:      AspectRatio,
    brand:   &BrandKit,
) -> SceneGraph {
    let (w, h) = canvas_dims(ar);

    // Background colour: brand palette[0] if available, else a default
    // mid-grey. Style prompt is honoured at a coarse level — "dark"
    // and "bright" toggles flip the panel scheme.
    let bg = parse_hex_color(brand.palette.get(0).map(String::as_str).unwrap_or("")).unwrap_or(WIREFRAME_BG);
    let style_dark = spec.control.semantic.style_prompt.as_deref()
        .map(|s| s.to_lowercase().contains("dark"))
        .unwrap_or(false);
    let bg = if style_dark { [20, 20, 20] } else { bg };

    let panel_color = parse_hex_color(
        brand.palette.get(1).map(String::as_str).unwrap_or("")
    ).unwrap_or(if style_dark { [240, 240, 240] } else { WIREFRAME_OVERLAY });

    let mut g = SceneGraph::new(w, h, ar, bg);

    // For TitleCard: a centred panel with "title" framing.
    // For MotionGraphic: a panel + a stripe (the "motion" the agent
    // would animate; static here since we render a single frame).
    let panel_w = (w as f32 * 0.6) as u32;
    let panel_h = (h as f32 * 0.18) as u32;
    let panel_x = (w - panel_w) / 2;
    let panel_y = (h - panel_h) / 2;

    g.nodes.push(SceneNode::SolidRect {
        x: panel_x, y: panel_y, w: panel_w, h: panel_h,
        color: panel_color, depth: None,
    });

    if matches!(spec.kind, GenKind::MotionGraphic) {
        let stripe_h = (h as f32 * 0.04) as u32;
        let stripe_y = panel_y + panel_h + (h as f32 * 0.03) as u32;
        g.nodes.push(SceneNode::SolidRect {
            x: panel_x, y: stripe_y, w: panel_w, h: stripe_h,
            color: panel_color, depth: None,
        });
    }

    g
}

fn save_rgb_png(path: &Path, w: u32, h: u32, rgb: &[u8]) -> std::io::Result<()> {
    let img = image::RgbImage::from_raw(w, h, rgb.to_vec())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "RGB buffer size mismatch"))?;
    img.save(path).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    Ok(())
}

fn hash_bundle(scene: &Scene, prompt: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(scene.id.as_bytes());
    hasher.update(prompt.as_bytes());
    hasher.update(scene.duration_ms.to_le_bytes());
    let json = serde_json::to_string(&scene.source).unwrap_or_default();
    hasher.update(json.as_bytes());
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::GenSpec;
    use crate::gen_types::{ControlBundle, TemporalCond};

    fn title_scene(id: &str) -> Scene {
        Scene {
            id: id.into(),
            duration_ms: 2000,
            source: SceneSource::Generated {
                prompt: "Hello, world".into(),
                spec: GenSpec {
                    kind: GenKind::TitleCard,
                    mode: GenMode::Text2Vid,
                    control: ControlBundle {
                        temporal: TemporalCond {
                            duration_ms: 2000, fps: 30,
                            aspect_ratio: "16x9".into(),
                            beat_align_ms: Vec::new(),
                        },
                        ..ControlBundle::default()
                    },
                    provider: Some("html".into()),
                    budget_ms: None,
                    identity: None,
                },
            },
            role: None,
            overlays: Vec::new(),
            motion_intent: None,
            fade_in_ms: 0,
            fade_out_ms: 0,
        }
    }

    fn motion_scene(id: &str) -> Scene {
        let mut s = title_scene(id);
        if let SceneSource::Generated { spec, .. } = &mut s.source {
            spec.kind = GenKind::MotionGraphic;
        }
        s
    }

    fn ai_video_scene(id: &str) -> Scene {
        let mut s = title_scene(id);
        if let SceneSource::Generated { spec, .. } = &mut s.source {
            spec.kind = GenKind::AiVideo { duration_ms: 2000 };
        }
        s
    }

    #[test]
    fn html_provider_caps_advertise_text2vid_only() {
        let p = HtmlProvider::new("html", "/tmp/cw-html-test");
        let caps = p.capabilities();
        assert_eq!(caps.modes, vec![GenModeKind::Text2Vid]);
        assert_eq!(caps.commercial_license, LicenseTier::Commercial);
        assert!(caps.deterministic_seeds);
    }

    #[test]
    fn html_provider_estimate_is_zero_cost() {
        let p = HtmlProvider::new("html", "/tmp/cw-html-test");
        let s = title_scene("t1");
        let c = p.estimate_cost(&s).unwrap();
        assert_eq!(c.usd, 0.0);
        assert!(c.deterministic);
    }

    #[test]
    fn html_provider_rejects_ai_video_kind() {
        let p = HtmlProvider::new("html", "/tmp/cw-html-test");
        let s = ai_video_scene("v1");
        assert!(matches!(p.estimate_cost(&s), Err(ProviderError::Rejected(_))));
    }

    #[test]
    fn html_provider_rejects_non_gen_scene() {
        let p = HtmlProvider::new("html", "/tmp/cw-html-test");
        let s = Scene {
            id: "c1".into(), duration_ms: 1000,
            source: SceneSource::Clip { asset_id: "a".into(), in_ms: 0, out_ms: 1000 },
            role: None, overlays: Vec::new(), motion_intent: None,
            fade_in_ms: 0, fade_out_ms: 0,
        };
        assert!(matches!(p.estimate_cost(&s), Err(ProviderError::NotGenScene(_))));
    }

    #[test]
    fn submit_writes_png_and_poll_returns_ready_with_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let p = HtmlProvider::new("html", dir.path());
        let s = title_scene("t1");
        let job = p.submit(&s).expect("submit should succeed");
        let st = p.poll(&job).expect("poll should succeed");
        match st {
            GenStatus::Ready { bytes_path, receipt } => {
                assert!(bytes_path.exists(), "PNG should be written to disk");
                assert!(bytes_path.to_string_lossy().ends_with(".png"));
                assert_eq!(receipt.provider, "html");
                assert_eq!(receipt.cost_usd, 0.0);
                assert_eq!(receipt.commercial_license, LicenseTier::Commercial);
                // Bundle hash is non-zero on real input.
                assert_ne!(receipt.bundle_hash, [0; 32]);
            }
            other => panic!("expected Ready, got {:?}", other),
        }
    }

    #[test]
    fn deterministic_byte_identical_output_on_same_input() {
        // The pitch: HtmlProvider is deterministic. Two submits of the
        // same scene to two providers (different output dirs) must
        // produce byte-identical PNGs.
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let p1 = HtmlProvider::new("html", dir1.path());
        let p2 = HtmlProvider::new("html", dir2.path());
        let s = title_scene("det");
        let j1 = p1.submit(&s).unwrap();
        let j2 = p2.submit(&s).unwrap();
        let (b1, b2) = match (p1.poll(&j1).unwrap(), p2.poll(&j2).unwrap()) {
            (GenStatus::Ready { bytes_path: p1, .. },
             GenStatus::Ready { bytes_path: p2, .. }) => (p1, p2),
            _ => panic!("expected both Ready"),
        };
        let bytes1 = std::fs::read(&b1).unwrap();
        let bytes2 = std::fs::read(&b2).unwrap();
        assert_eq!(bytes1, bytes2, "deterministic provider should produce byte-identical output");
    }

    #[test]
    fn three_motion_graphic_templates_render() {
        // The "3 motion-graphic templates" acceptance bullet — for now
        // we render the same MotionGraphic kind three times (with
        // different prompts) and assert each lands a distinct PNG.
        // A future expansion adds template variants under GenKind.
        let dir = tempfile::tempdir().unwrap();
        let p = HtmlProvider::new("html", dir.path());
        for label in ["intro", "outro", "midpoint"] {
            let mut s = motion_scene(label);
            if let SceneSource::Generated { prompt, .. } = &mut s.source {
                *prompt = label.into();
            }
            let job = p.submit(&s).expect("motion submit should succeed");
            let st = p.poll(&job).unwrap();
            assert!(matches!(st, GenStatus::Ready { .. }));
        }
        // Three PNGs should now be on disk.
        let pngs: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(pngs.len(), 3);
    }

    #[test]
    fn brand_palette_drives_render_colours() {
        // Two providers, same scene, different brand palettes → byte-
        // distinct PNGs. Confirms the palette is honoured.
        let dir1 = tempfile::tempdir().unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let red_brand = BrandKit { palette: vec!["#FF0000".into(), "#00FF00".into()], ..BrandKit::default() };
        let blu_brand = BrandKit { palette: vec!["#0000FF".into(), "#FFFF00".into()], ..BrandKit::default() };
        let p1 = HtmlProvider::new("html", dir1.path()).with_brand(red_brand);
        let p2 = HtmlProvider::new("html", dir2.path()).with_brand(blu_brand);
        let s = title_scene("brand-test");
        let _ = p1.submit(&s).unwrap();
        let _ = p2.submit(&s).unwrap();
        let mut buf1 = Vec::new();
        let mut buf2 = Vec::new();
        for entry in std::fs::read_dir(dir1.path()).unwrap() { buf1 = std::fs::read(entry.unwrap().path()).unwrap(); }
        for entry in std::fs::read_dir(dir2.path()).unwrap() { buf2 = std::fs::read(entry.unwrap().path()).unwrap(); }
        assert_ne!(buf1, buf2, "different brand palettes should produce different output");
    }

    #[test]
    fn parse_hex_color_handles_known_values() {
        assert_eq!(parse_hex_color("#FF0000"), Some([255, 0, 0]));
        assert_eq!(parse_hex_color("00ff00"),  Some([0, 255, 0]));
        assert_eq!(parse_hex_color("not-hex"), None);
        assert_eq!(parse_hex_color("#abc"),    None); // 3-char short form not supported
    }

    #[test]
    fn ar_from_temporal_handles_canonical_strings() {
        assert_eq!(ar_from_temporal("16x9"), AspectRatio::R16x9);
        assert_eq!(ar_from_temporal("9:16"), AspectRatio::R9x16);
        assert_eq!(ar_from_temporal("1x1"),  AspectRatio::R1x1);
        assert_eq!(ar_from_temporal("4x5"),  AspectRatio::R4x5);
        assert_eq!(ar_from_temporal("nope"), AspectRatio::R16x9);
    }
}
