//! Hero-frame pre-gen — Curious Refuge "lock the look" technique.
//!
//! Pure logic for the four-panel hero-frame step. One image-gen call
//! returns a composite (1×4 strip or 2×2 grid) covering the spot's N
//! key moments; we crop locally into individual panels and emit a
//! mapping from shot id → panel path. Downstream per-shot still gen
//! references the matching panel so palette + lighting hold across
//! the spot.
//!
//! Source: `docs/research/text-in-ai-video.md` §"What we researched
//! but never built" item 1.
//!
//! Network IO and the FAL adapter call live in the CLI binary; this
//! module owns prompt assembly, hero-shot selection, crop math, and
//! the `panels.json` manifest format.
//!
//! Curious Refuge teaches generating the **4 hero shots** in one
//! batch to lock lighting and color across an entire spot. v0 picks
//! the first N distinct shots (by shot id) — selection heuristics
//! refine later.

use std::path::{Path, PathBuf};

use image::{DynamicImage, GenericImageView, ImageError};
use serde::{Deserialize, Serialize};

use super::{Generation, Shot, ShotType, Storyboard};

/// Panel layout. `Strip1x4` is a horizontal strip (4 panels left-to-right,
/// each landscape). `Grid2x2` packs 4 panels in a square — pick this when
/// the storyboard is portrait/square or you want denser ref tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanelLayout {
    /// Horizontal strip — four landscape panels left-to-right.
    Strip1x4,
    /// Square grid — four panels arranged TL/TR/BL/BR.
    Grid2x2,
}

impl PanelLayout {
    /// Parse `"1x4"` / `"2x2"`.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "1x4" | "1X4" | "strip" | "strip-1x4" => Some(Self::Strip1x4),
            "2x2" | "2X2" | "grid" | "grid-2x2" => Some(Self::Grid2x2),
            _ => None,
        }
    }

    /// Recommended Fal `image_size` hint for the composite call. The
    /// Seedream "21:9" preset is unavailable; landscape_16_9 stretches
    /// fine across 1×4 (the model handles aspect inside the prompt).
    pub fn image_size_hint(self) -> &'static str {
        match self {
            Self::Strip1x4 => "landscape_16_9",
            Self::Grid2x2 => "square_hd",
        }
    }

    /// Total cells in the layout.
    pub fn cell_count(self) -> usize {
        4
    }

    /// Human-readable arrangement phrase for the composite prompt.
    pub fn arrangement(self) -> &'static str {
        match self {
            Self::Strip1x4 => "1x4 horizontal strip, four equal panels left to right",
            Self::Grid2x2 => "2x2 grid, four equal panels (top-left, top-right, bottom-left, bottom-right)",
        }
    }

    /// Compute the pixel rectangle for cell `i` (0-based) given the
    /// composite image dimensions. Returns `(x, y, w, h)`.
    ///
    /// Layout is exact-division — the rightmost / bottom panels absorb
    /// the remainder when `total_w % cols != 0`. Matches the user's
    /// intuition that "the panels are equal-sized" while staying
    /// loss-free on odd input dimensions.
    pub fn cell_rect(self, i: usize, total_w: u32, total_h: u32) -> (u32, u32, u32, u32) {
        debug_assert!(i < 4);
        match self {
            Self::Strip1x4 => {
                let cw = total_w / 4;
                let x = (i as u32) * cw;
                let w = if i == 3 { total_w - x } else { cw };
                (x, 0, w, total_h)
            }
            Self::Grid2x2 => {
                let cw = total_w / 2;
                let ch = total_h / 2;
                let col = (i as u32) % 2;
                let row = (i as u32) / 2;
                let x = col * cw;
                let y = row * ch;
                let w = if col == 1 { total_w - x } else { cw };
                let h = if row == 1 { total_h - y } else { ch };
                (x, y, w, h)
            }
        }
    }
}

/// `panels.json` — shot-id → panel image path mapping. Written next to
/// the cropped PNGs so downstream `scene-still` calls can resolve which
/// panel to use as a reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanelManifest {
    /// Schema version. Bump on breaking changes.
    pub version: u32,
    /// Layout the composite was generated in.
    pub layout: PanelLayout,
    /// Sidecar reference back to the original composite image.
    pub composite_path: PathBuf,
    /// Per-shot panel mapping. Order matches `Storyboard.shots`
    /// selection order.
    pub panels: Vec<PanelEntry>,
}

/// One panel = one shot. `shot_id` matches a `Storyboard.shots[*].id`;
/// `panel_path` is the cropped image; `panel_index` is its position in
/// the composite (0..cell_count).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PanelEntry {
    /// Matches `Storyboard.shots[*].id`.
    pub shot_id: String,
    /// Position in the composite (0..cell_count).
    pub panel_index: usize,
    /// Path to the cropped panel image on disk.
    pub panel_path: PathBuf,
    /// The synthesized per-shot prompt fragment — kept so downstream
    /// gen can reuse it as the scene-still prompt.
    pub prompt_fragment: String,
}

impl PanelManifest {
    /// Look up a panel by shot id.
    pub fn lookup(&self, shot_id: &str) -> Option<&PanelEntry> {
        self.panels.iter().find(|p| p.shot_id == shot_id)
    }
}

/// Pick up to 4 "hero" shots from the storyboard. v0 heuristic: walk
/// `storyboard.shots` in order, keep distinct `id`s, stop at 4. If the
/// storyboard has fewer than 4 shots we make fewer panels (we don't
/// pad).
///
/// Returns a slice of `Shot` references in storyboard order. Callers
/// asking for an explicit `n` panels (e.g. 2x2 with only 2 shots
/// available) get the actual count back — the caller picks the layout
/// dynamically or accepts blank cells.
pub fn pick_hero_shots(storyboard: &Storyboard, max_panels: usize) -> Vec<&Shot> {
    let mut seen: Vec<&str> = Vec::new();
    let mut picked: Vec<&Shot> = Vec::new();
    for shot in &storyboard.shots {
        if picked.len() >= max_panels {
            break;
        }
        if !seen.contains(&shot.id.as_str()) {
            seen.push(shot.id.as_str());
            picked.push(shot);
        }
    }
    picked
}

/// Build the per-shot prompt fragment used inside the composite call
/// and stored on the panel manifest.
///
/// When `shot.attributes` is `Some`, the L-Storyboard assembly path
/// wins — `ShotAttributes::to_prompt()` carries enough structure that
/// appending the shot-type label would duplicate the `camera` slot.
/// Otherwise the legacy path runs: Img2Vid carries `motion_prompt`,
/// Txt2Vid + Controlnet carry `prompt`, StockSearch carries `query`,
/// Native falls back to subject — all suffixed with the shot-type
/// vocabulary.
pub fn shot_prompt_fragment(shot: &Shot) -> String {
    if let Some(attrs) = &shot.attributes {
        return attrs.to_prompt();
    }
    let from_generation = match &shot.generation {
        Generation::Txt2Vid { prompt, .. } => Some(prompt.clone()),
        Generation::Img2Vid { motion_prompt, .. } => Some(motion_prompt.clone()),
        Generation::Controlnet { prompt, .. } => Some(prompt.clone()),
        Generation::StockSearch { query, .. } => Some(query.clone()),
        Generation::Native { .. } => None,
    };
    let base = from_generation
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| shot.subject.clone());
    format!("{} ({})", base, shot_type_label(shot.shot_type))
}

fn shot_type_label(t: ShotType) -> &'static str {
    match t {
        ShotType::Ecu => "extreme close-up",
        ShotType::Cu => "close-up",
        ShotType::Ms => "medium shot",
        ShotType::Mws => "medium-wide shot",
        ShotType::Ws => "wide shot",
        ShotType::Ews => "extreme wide shot",
    }
}

/// Assemble the composite prompt that goes to Seedream / NB-Pro. The
/// preamble locks color + lighting across panels; the per-panel lines
/// describe each moment.
pub fn compose_prompt(layout: PanelLayout, shots: &[&Shot]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Four-panel storyboard layout, {arrangement}, \
         consistent cinematic lighting and color palette across all panels, \
         match color temperature and key-light direction across every panel. ",
        arrangement = layout.arrangement(),
    ));
    for (i, shot) in shots.iter().enumerate() {
        out.push_str(&format!(
            "Panel {n} \u{2014} {frag}. ",
            n = i + 1,
            frag = shot_prompt_fragment(shot),
        ));
    }
    out.push_str("Treat all four panels as one cohesive scene — same time of day, same palette, same film stock.");
    out
}

/// Errors raised while splitting a composite image into panels.
#[derive(Debug, thiserror::Error)]
pub enum SplitError {
    /// Image decoder rejected the composite (corrupt or unsupported format).
    #[error("decode composite: {0}")]
    Decode(#[from] ImageError),
    /// Composite reported zero width or height.
    #[error("composite is empty (0x0)")]
    Empty,
    /// File system error while creating the output directory or writing a panel.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Split a composite image into N panels and write each as PNG under
/// `out_dir/panel-{i+1}.png`. Returns the list of written paths in
/// order. The output directory is created if missing.
pub fn split_composite(
    composite_path: &Path,
    out_dir: &Path,
    layout: PanelLayout,
    panel_count: usize,
) -> Result<Vec<PathBuf>, SplitError> {
    let img = image::open(composite_path)?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(SplitError::Empty);
    }
    std::fs::create_dir_all(out_dir)?;
    let mut out_paths = Vec::with_capacity(panel_count);
    for i in 0..panel_count {
        let (x, y, cw, ch) = layout.cell_rect(i, w, h);
        let panel: DynamicImage = img.crop_imm(x, y, cw, ch);
        let out = out_dir.join(format!("panel-{}.png", i + 1));
        panel.save(&out)?;
        out_paths.push(out);
    }
    Ok(out_paths)
}

/// Build a `PanelManifest` from picked shots + written panel paths.
/// Panicking on length mismatch is intentional — the caller controls
/// both sides and this is an internal invariant.
pub fn build_manifest(
    layout: PanelLayout,
    composite_path: PathBuf,
    shots: &[&Shot],
    panel_paths: Vec<PathBuf>,
) -> PanelManifest {
    assert_eq!(
        shots.len(),
        panel_paths.len(),
        "panel/shot length mismatch ({} vs {})",
        shots.len(),
        panel_paths.len(),
    );
    let panels = shots
        .iter()
        .zip(panel_paths.into_iter())
        .enumerate()
        .map(|(i, (shot, panel_path))| PanelEntry {
            shot_id: shot.id.clone(),
            panel_index: i,
            panel_path,
            prompt_fragment: shot_prompt_fragment(shot),
        })
        .collect();
    PanelManifest {
        version: 1,
        layout,
        composite_path,
        panels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storyboard::{
        ActionLine, CameraMovement, CameraSide, SceneAnnotation, ShotType, Storyboard,
    };
    use image::{ImageBuffer, Rgba, RgbaImage};

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("gamut-hero-panels-{name}"))
    }

    fn shot(id: &str, subject: &str, prompt: &str, shot_type: ShotType) -> Shot {
        Shot {
            id: id.into(),
            shot_index: 0,
            scene_index: 0,
            screenplay_element_index: 0,
            start_secs: 0.0,
            duration_secs: 2.0,
            shot_type,
            framing: None,
            camera_movement: CameraMovement::Static,
            camera_side: CameraSide::Center,
            subject: subject.into(),
            generation: Generation::Txt2Vid {
                prompt: prompt.into(),
                backend: "veo".into(),
                seed: None,
                resolved_path: None,
            },
            transition_in: None,
            motion_vector_exit: None,
            motion_vector_entry: None,
            audio_ref: None,
            expected_checks: vec![],
            prev_shot_id: None,
            attributes: None,
        }
    }

    fn storyboard_with_shots(shots: Vec<Shot>) -> Storyboard {
        Storyboard {
            version: 1,
            duration_secs: shots.iter().map(|s| s.duration_secs).sum(),
            fps: 30,
            resolution: [1920, 1080],
            screenplay_ref: "x.fountain".into(),
            velocity_ref: "v.json".into(),
            voices_ref: None,
            style_bible_ref: None,
            scenes: vec![SceneAnnotation {
                scene_index: 0,
                slugline: "EXT. WORLD - DAY".into(),
                first_shot: 0,
                shot_count: shots.len(),
                action_line: Some(ActionLine {
                    from: [0.0, 0.0],
                    to: [1.0, 0.0],
                    labels: vec![],
                }),
            }],
            shots,
        }
    }

    #[test]
    fn parse_layout_accepts_known_aliases() {
        assert_eq!(PanelLayout::parse("1x4"), Some(PanelLayout::Strip1x4));
        assert_eq!(PanelLayout::parse("2x2"), Some(PanelLayout::Grid2x2));
        assert_eq!(PanelLayout::parse("strip"), Some(PanelLayout::Strip1x4));
        assert_eq!(PanelLayout::parse("grid"), Some(PanelLayout::Grid2x2));
        assert_eq!(PanelLayout::parse("nope"), None);
    }

    #[test]
    fn strip_1x4_cell_rects_partition_evenly_at_clean_widths() {
        let layout = PanelLayout::Strip1x4;
        let rects: Vec<_> = (0..4).map(|i| layout.cell_rect(i, 1024, 256)).collect();
        assert_eq!(rects[0], (0, 0, 256, 256));
        assert_eq!(rects[1], (256, 0, 256, 256));
        assert_eq!(rects[2], (512, 0, 256, 256));
        assert_eq!(rects[3], (768, 0, 256, 256));
        let total: u32 = rects.iter().map(|(_, _, w, _)| *w).sum();
        assert_eq!(total, 1024);
    }

    #[test]
    fn strip_1x4_remainder_absorbed_by_last_panel() {
        let layout = PanelLayout::Strip1x4;
        let rects: Vec<_> = (0..4).map(|i| layout.cell_rect(i, 1027, 256)).collect();
        let total: u32 = rects.iter().map(|(_, _, w, _)| *w).sum();
        assert_eq!(total, 1027);
        assert_eq!(rects[3].2, 259); // 256 + 3 remainder
    }

    #[test]
    fn grid_2x2_partitions_quadrants() {
        let layout = PanelLayout::Grid2x2;
        let rects: Vec<_> = (0..4).map(|i| layout.cell_rect(i, 1024, 1024)).collect();
        assert_eq!(rects[0], (0, 0, 512, 512));
        assert_eq!(rects[1], (512, 0, 512, 512));
        assert_eq!(rects[2], (0, 512, 512, 512));
        assert_eq!(rects[3], (512, 512, 512, 512));
    }

    #[test]
    fn grid_2x2_remainder_absorbed_by_right_and_bottom() {
        let layout = PanelLayout::Grid2x2;
        let rects: Vec<_> = (0..4).map(|i| layout.cell_rect(i, 1025, 1027)).collect();
        let total_w_top: u32 = rects[0].2 + rects[1].2;
        let total_h_left: u32 = rects[0].3 + rects[2].3;
        assert_eq!(total_w_top, 1025);
        assert_eq!(total_h_left, 1027);
    }

    #[test]
    fn pick_hero_shots_caps_at_four_and_skips_duplicates() {
        let shots = vec![
            shot("a", "car", "a car", ShotType::Ws),
            shot("b", "face", "a face", ShotType::Cu),
            shot("a", "car-dup", "dup", ShotType::Ws),
            shot("c", "skyline", "city", ShotType::Ews),
            shot("d", "hand", "a hand", ShotType::Ecu),
            shot("e", "logo", "a logo", ShotType::Ms),
        ];
        let sb = storyboard_with_shots(shots);
        let picked = pick_hero_shots(&sb, 4);
        assert_eq!(picked.len(), 4);
        let ids: Vec<&str> = picked.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn pick_hero_shots_under_four_shots_returns_what_exists() {
        let shots = vec![
            shot("a", "car", "a car", ShotType::Ws),
            shot("b", "face", "a face", ShotType::Cu),
        ];
        let sb = storyboard_with_shots(shots);
        let picked = pick_hero_shots(&sb, 4);
        assert_eq!(picked.len(), 2);
    }

    #[test]
    fn compose_prompt_mentions_every_panel() {
        let shots = vec![
            shot("a", "car", "a red sports car on a wet street", ShotType::Ws),
            shot("b", "face", "the driver smiling, headlights flaring", ShotType::Cu),
            shot("c", "skyline", "downtown skyline at dusk", ShotType::Ews),
            shot("d", "logo", "the brand logo on the hood", ShotType::Ecu),
        ];
        let sb = storyboard_with_shots(shots);
        let picked = pick_hero_shots(&sb, 4);
        let prompt = compose_prompt(PanelLayout::Strip1x4, &picked);
        assert!(prompt.contains("Panel 1"));
        assert!(prompt.contains("Panel 2"));
        assert!(prompt.contains("Panel 3"));
        assert!(prompt.contains("Panel 4"));
        assert!(prompt.contains("red sports car"));
        assert!(prompt.contains("color temperature"));
        assert!(prompt.contains("1x4 horizontal strip"));
    }

    #[test]
    fn shot_prompt_fragment_prefers_generation_payload() {
        let s = shot("a", "car", "a red sports car on a wet street", ShotType::Ws);
        let frag = shot_prompt_fragment(&s);
        assert!(frag.contains("red sports car"));
        assert!(frag.contains("wide shot"));
    }

    #[test]
    fn shot_prompt_fragment_falls_back_to_subject_for_native() {
        let mut s = shot("a", "title-card", "", ShotType::Cu);
        s.generation = Generation::Native {
            html: "scene.html".into(),
        };
        let frag = shot_prompt_fragment(&s);
        assert!(frag.contains("title-card"));
        assert!(frag.contains("close-up"));
    }

    #[test]
    fn split_composite_strip_1x4_writes_four_pngs() {
        let composite_path = tmp("strip-composite.png");
        let out_dir = tmp("strip-out");
        let _ = std::fs::remove_file(&composite_path);
        let _ = std::fs::remove_dir_all(&out_dir);

        // 256x64 strip: four 64x64 panels in distinct colors.
        let mut img: RgbaImage = ImageBuffer::new(256, 64);
        for (x, _y, px) in img.enumerate_pixels_mut() {
            let band = x / 64;
            *px = match band {
                0 => Rgba([255, 0, 0, 255]),
                1 => Rgba([0, 255, 0, 255]),
                2 => Rgba([0, 0, 255, 255]),
                _ => Rgba([255, 255, 0, 255]),
            };
        }
        img.save(&composite_path).unwrap();

        let paths =
            split_composite(&composite_path, &out_dir, PanelLayout::Strip1x4, 4).unwrap();
        assert_eq!(paths.len(), 4);
        for (i, expected_color) in [
            [255u8, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 0],
        ]
        .iter()
        .enumerate()
        {
            let p = image::open(&paths[i]).unwrap().to_rgba8();
            assert_eq!(p.dimensions(), (64, 64));
            let mid = p.get_pixel(32, 32).0;
            assert_eq!(&mid[..3], &expected_color[..]);
        }
    }

    #[test]
    fn split_composite_grid_2x2_writes_four_quadrants() {
        let composite_path = tmp("grid-composite.png");
        let out_dir = tmp("grid-out");
        let _ = std::fs::remove_file(&composite_path);
        let _ = std::fs::remove_dir_all(&out_dir);

        let mut img: RgbaImage = ImageBuffer::new(128, 128);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let col = x / 64;
            let row = y / 64;
            *px = match (row, col) {
                (0, 0) => Rgba([255, 0, 0, 255]),
                (0, 1) => Rgba([0, 255, 0, 255]),
                (1, 0) => Rgba([0, 0, 255, 255]),
                _ => Rgba([255, 255, 0, 255]),
            };
        }
        img.save(&composite_path).unwrap();

        let paths =
            split_composite(&composite_path, &out_dir, PanelLayout::Grid2x2, 4).unwrap();
        assert_eq!(paths.len(), 4);
        let p0 = image::open(&paths[0]).unwrap().to_rgba8();
        let p3 = image::open(&paths[3]).unwrap().to_rgba8();
        assert_eq!(&p0.get_pixel(10, 10).0[..3], &[255, 0, 0]);
        assert_eq!(&p3.get_pixel(10, 10).0[..3], &[255, 255, 0]);
    }

    #[test]
    fn manifest_round_trips_through_json() {
        let shots = vec![
            shot("a", "car", "a car", ShotType::Ws),
            shot("b", "face", "a face", ShotType::Cu),
        ];
        let sb = storyboard_with_shots(shots);
        let picked = pick_hero_shots(&sb, 2);
        let manifest = build_manifest(
            PanelLayout::Strip1x4,
            PathBuf::from("composite.png"),
            &picked,
            vec![
                PathBuf::from("panel-1.png"),
                PathBuf::from("panel-2.png"),
            ],
        );
        let json = serde_json::to_string(&manifest).unwrap();
        let back: PanelManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.panels.len(), 2);
        assert_eq!(back.lookup("a").unwrap().panel_index, 0);
        assert_eq!(
            back.lookup("b").unwrap().panel_path,
            PathBuf::from("panel-2.png")
        );
        assert!(back.lookup("c").is_none());
    }
}
