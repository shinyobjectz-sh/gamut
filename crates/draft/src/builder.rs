//! Deterministic Draft builder. Same asset map + same brief + same
//! engine version → byte-identical Draft (modulo `created_at`). The
//! determinism contract is the agent's superpower: it makes drafts
//! cacheable, replayable, and testable as static fixtures.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use colorwave_compose::digest::ENGINE_VERSION;
use colorwave_compose::transitions::Transition;

use crate::asset_map::{Asset, AssetKind, AssetMap};
use crate::brief::Brief;
use crate::draft::{Draft, GenSpec, OverlaySpec, Scene, SceneSource, TransitionSpec};
use crate::heuristics::{cut_cadence_ms, scene_count, target_aspect_ratios, target_duration_ms};

/// Build a draft from an asset map + brief deterministically. The only
/// non-deterministic field is `created_at` (unix epoch seconds at build
/// time); the rest is a pure function of inputs.
///
/// Returns `Err` if the inputs can't yield a sensible draft (e.g. no
/// assets at all and no Generated scenes will be added).
pub fn build_draft(map: &AssetMap, brief: &Brief, now_secs: i64) -> Result<Draft, BuildError> {
    if map.assets.is_empty() && brief.scene_count.is_none() {
        return Err(BuildError::Empty(
            "asset map has no assets and brief doesn't request synthetic scene_count".into()
        ));
    }

    let n_scenes = scene_count(map, brief).value as usize;
    let cadence  = cut_cadence_ms(map, brief).value;
    let target_d = target_duration_ms(map, brief).value;

    // Pick scene assets in a stable order. Within each kind, bucket
    // clips by narrative role (intro → body → cta) so the produced
    // draft puts hook-tagged clips first and call-to-action clips
    // last. Within each bucket, id sort keeps the build deterministic.
    let mut clip_pool: Vec<&Asset> = map.assets.iter()
        .filter(|a| a.kind == AssetKind::Clip).collect();
    let mut still_pool: Vec<&Asset> = map.assets.iter()
        .filter(|a| a.kind == AssetKind::Still).collect();
    bucket_by_role(&mut clip_pool);
    bucket_by_role(&mut still_pool);

    // Per-scene role: derived from the asset that scene picks. We
    // resolve roles up front so duration weighting can use them.
    let scene_roles: Vec<Option<&'static str>> = (0..n_scenes)
        .map(|i| pick_role(&clip_pool, &still_pool, i))
        .collect();

    // Distribute target duration across scenes. When at least one
    // scene has a narrative role, weight durations per role so the
    // body of the piece breathes and the bookends are tighter.
    // Without role info, fall back to uniform — preserves the
    // deterministic-input contract for tag-less corpora.
    let durations = distribute_durations(target_d, &scene_roles);

    let mut scenes      = Vec::with_capacity(n_scenes);
    let mut transitions = Vec::with_capacity(n_scenes);

    let longform_reuse = n_scenes > clip_pool.len().max(still_pool.len()).max(1);

    for i in 0..n_scenes {
        let dur     = durations[i].max(100);
        let source  = pick_source(&clip_pool, &still_pool, i, n_scenes);
        let role    = scene_roles[i].map(|s| s.to_string());
        let id      = format!("scene-{:02}", i + 1);
        let motion_intent = (longform_reuse || role.is_some())
            .then(|| scene_motion_intent(role.as_deref().unwrap_or("body"), brief, i, n_scenes));

        scenes.push(Scene {
            id,
            duration_ms: dur,
            source,
            role,
            overlays: Vec::new(),
            motion_intent,
            fade_in_ms: 0,
            fade_out_ms: 0,
        });

        // First scene opens with HardCut (effectively "scene fades in
        // from black"); subsequent scenes use the asset-map-derived
        // pacing default — fast pacing → HardCut, slow → Dissolve.
        let kind = if i == 0 { Transition::HardCut }
                   else if cadence < 1000 { Transition::HardCut }
                   else { Transition::Dissolve };
        let dur = if kind == Transition::HardCut { 0 } else { 250 };
        transitions.push(TransitionSpec { kind, duration_ms: dur });
    }

    let aspect_ratios = target_aspect_ratios(map, brief).value;

    let id = stable_id(map, brief);

    Ok(Draft {
        id,
        engine_version: ENGINE_VERSION,
        created_at: now_secs,
        scenes,
        transitions,
        project_overlays: project_overlays_default(brief),
        aspect_ratios,
        notes: build_notes(map, brief),
    })
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("nothing to build a draft from: {0}")]
    Empty(String),
}

/// Bucket assets by narrative role (intro / body / cta), id-sorted
/// within each bucket. The agent can override scene order later via
/// the renderer; this is the heuristic default.
///
/// Determinism contract: identical input vec → identical output
/// permutation. Role lookup reads only `Asset.tags` (already part
/// of the hash); id-sort within bucket is the tiebreaker.
fn bucket_by_role(pool: &mut Vec<&Asset>) {
    pool.sort_by(|a, b| {
        let ra = role_rank(role_for(a));
        let rb = role_rank(role_for(b));
        ra.cmp(&rb).then_with(|| a.id.cmp(&b.id))
    });
}

/// Read the narrative role from an asset's tags, if any. The agent
/// authors tags directly into the asset map; we read the canonical
/// vocabulary here. Unknown / absent → None (treated as "body").
fn role_for(asset: &Asset) -> Option<&'static str> {
    for t in &asset.tags {
        match t.as_str() {
            "intro" | "hook" | "open"     => return Some("intro"),
            "cta"   | "outro" | "close"   => return Some("cta"),
            "body"  | "proof" | "process" => return Some("body"),
            _ => {}
        }
    }
    None
}

/// Rank for sorting: intro < body < cta.
fn role_rank(role: Option<&str>) -> u8 {
    match role {
        Some("intro") => 0,
        Some("cta")   => 2,
        _             => 1, // body / unknown
    }
}

/// Resolve the role for scene index `i` by looking at the asset
/// `pick_source` would pick. Mirrors `pick_source`'s indexing logic
/// so the role and the source line up. Stills inherit roles too.
fn pick_role(
    clip_pool:  &[&Asset],
    still_pool: &[&Asset],
    i: usize,
) -> Option<&'static str> {
    if !clip_pool.is_empty() {
        role_for(clip_pool[i % clip_pool.len()])
    } else if !still_pool.is_empty() {
        role_for(still_pool[i % still_pool.len()])
    } else {
        None
    }
}

/// Distribute `target_d` across scenes, weighting by narrative role
/// when any scene has one. Returns a Vec of per-scene durations in
/// ms whose sum equals `target_d` (modulo integer rounding handled
/// by the remainder distribution).
///
/// Weights chosen for a "breathe" feel: intros + ctas tighter, body
/// gets the room. Sum = 2.85 across the canonical 3-role pattern;
/// other arrangements normalise the same way.
///
/// Determinism: identical (target_d, roles) → identical output.
/// Without role info, falls back to even split + remainder-front
/// (matches the prior behaviour exactly so tag-less drafts don't
/// shift bytes).
fn distribute_durations(
    target_d: u32,
    roles:    &[Option<&'static str>],
) -> Vec<u32> {
    if roles.is_empty() { return Vec::new(); }
    let any_role = roles.iter().any(Option::is_some);
    let n = roles.len() as u32;

    if !any_role {
        // Tag-less corpus: keep prior behaviour byte-identical.
        let per   = target_d / n;
        let extra = target_d - per * n;
        return (0..n)
            .map(|i| per + if i < extra { 1 } else { 0 })
            .collect();
    }

    let weights: Vec<f64> = roles
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let base = match *r {
                Some("intro") => 0.85,
                Some("cta") => 0.80,
                _ => 1.20, // body / unknown gets the room
            };
            if roles.len() <= 3 {
                return base;
            }
            let phase = if roles.len() == 1 {
                0.0
            } else {
                i as f64 / (roles.len() - 1) as f64
            };
            let phase_mult = match *r {
                Some("intro") => 1.06 - (phase * 0.18),
                Some("cta") => 0.90 + (phase * 0.25),
                _ => {
                    let centre_bias = 1.0 - ((phase - 0.52).abs() * 0.35);
                    centre_bias.max(0.90)
                }
            };
            base * phase_mult
        })
        .collect();
    let sum: f64 = weights.iter().sum();

    // Scale and floor; track remainder to redistribute deterministically
    // to body scenes first (then by index).
    let mut out: Vec<u32> = weights.iter()
        .map(|w| ((target_d as f64) * w / sum).floor() as u32)
        .collect();
    let assigned: u32 = out.iter().sum();
    let mut remainder = target_d.saturating_sub(assigned);

    // Distribute remainder ms one at a time. Body first (so the
    // breathing room actually grows), then in original index order.
    let mut order: Vec<usize> = (0..roles.len()).collect();
    order.sort_by_key(|&i| match roles[i] { Some("intro") => 1, Some("cta") => 2, _ => 0 });
    let mut k = 0;
    while remainder > 0 && !order.is_empty() {
        out[order[k % order.len()]] += 1;
        remainder -= 1;
        k += 1;
    }
    out
}

fn pick_source(
    clip_pool: &[&Asset],
    still_pool: &[&Asset],
    i: usize,
    n_scenes: usize,
) -> SceneSource {
    // Prefer clips while available; fall back to stills.
    if !clip_pool.is_empty() {
        let asset_idx = i % clip_pool.len();
        let reuse_idx = i / clip_pool.len();
        let a = clip_pool[asset_idx];
        let dur = a.duration_ms.unwrap_or(3000);
        let repeat_count = ((n_scenes + clip_pool.len() - 1 - asset_idx) / clip_pool.len()).max(1);
        let segment_len = (dur / repeat_count as u32).max(1000).min(dur);
        let in_ms = ((reuse_idx as u32) * segment_len).min(dur.saturating_sub(500));
        let out_ms = (in_ms + segment_len).min(dur).max((in_ms + 500).min(dur));
        SceneSource::Clip { asset_id: a.id.clone(), in_ms, out_ms }
    } else if !still_pool.is_empty() {
        let a = still_pool[i % still_pool.len()];
        SceneSource::Still { asset_id: a.id.clone(), at_ms: 0 }
    } else {
        // No assets at all but the caller still asked for scenes —
        // emit a Generated placeholder. P3.12a's GenSpec defaults to
        // TitleCard kind + Text2Vid mode + empty control bundle, so
        // the placeholder is renderable through the HtmlProvider
        // without a budget gate.
        SceneSource::Generated {
            prompt: format!("scene {} placeholder", i + 1),
            spec: GenSpec::default(),
        }
    }
}

fn scene_motion_intent(role: &str, brief: &Brief, i: usize, n_scenes: usize) -> String {
    let pacing = brief
        .pacing
        .map(|p| format!("{p:?}").to_ascii_lowercase())
        .unwrap_or_else(|| "default".into());
    let phase = if i == 0 {
        "open"
    } else if i + 1 == n_scenes {
        "close"
    } else if i < n_scenes / 3 {
        "develop"
    } else if i < (n_scenes * 2) / 3 {
        "deepen"
    } else {
        "resolve"
    };
    format!("{role}:{phase}:{pacing}")
}

fn project_overlays_default(_brief: &Brief) -> Vec<OverlaySpec> {
    // No project-level overlays by default — the agent adds them
    // explicitly when it wants captions / lower-thirds / watermarks.
    // Future heuristic placement reaches for engine.place_overlay
    // which lives in colorwave-compose.
    Vec::new()
}

fn build_notes(map: &AssetMap, brief: &Brief) -> String {
    let mut s = String::new();
    s.push_str("Draft generated from heuristic defaults.\n");
    let n   = scene_count(map, brief);
    let cad = cut_cadence_ms(map, brief);
    let dur = target_duration_ms(map, brief);
    let ar  = target_aspect_ratios(map, brief);
    s.push_str(&format!("- scenes: {} ({})\n", n.value, n.reason));
    s.push_str(&format!("- cadence: {}ms ({})\n", cad.value, cad.reason));
    s.push_str(&format!("- duration: {}ms ({})\n", dur.value, dur.reason));
    s.push_str(&format!("- aspect ratios: {:?} ({})\n", ar.value, ar.reason));
    s
}

/// Stable id that's a function of (asset_map_hash, brief_hash, engine_version).
fn stable_id(map: &AssetMap, brief: &Brief) -> String {
    let mut h = DefaultHasher::new();
    // Hash a serialised, canonical form. serde_json with default
    // settings is *not* order-deterministic for HashMap<String, V> —
    // we pre-sort by serialising to serde_json::Value first and then
    // walking it deterministically.
    let map_v   = serde_json::to_value(map).unwrap_or(serde_json::Value::Null);
    let brief_v = serde_json::to_value(brief).unwrap_or(serde_json::Value::Null);
    canonical_hash(&map_v, &mut h);
    canonical_hash(&brief_v, &mut h);
    ENGINE_VERSION.hash(&mut h);
    format!("draft-{:016x}", h.finish())
}

fn canonical_hash(v: &serde_json::Value, h: &mut DefaultHasher) {
    use serde_json::Value::*;
    match v {
        Null      => 0u8.hash(h),
        Bool(b)   => { 1u8.hash(h); b.hash(h); }
        Number(n) => { 2u8.hash(h); n.to_string().hash(h); }
        String(s) => { 3u8.hash(h); s.hash(h); }
        Array(xs) => {
            4u8.hash(h);
            (xs.len() as u64).hash(h);
            for x in xs { canonical_hash(x, h); }
        }
        Object(m) => {
            5u8.hash(h);
            // BTree-ordered keys for determinism (Map has no inherent
            // canonical order across implementations).
            let mut keys: Vec<&str> = m.keys().map(|k| k.as_str()).collect();
            keys.sort();
            (keys.len() as u64).hash(h);
            for k in &keys {
                (*k).hash(h);
                canonical_hash(&m[*k], h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::{Asset, AssetKind};

    fn map_with(assets: Vec<Asset>) -> AssetMap {
        AssetMap { version: 1, assets, ..AssetMap::default() }
    }
    fn clip(id: &str) -> Asset {
        Asset {
            id: id.into(), kind: AssetKind::Clip,
            path: format!("{id}.mp4").into(),
            duration_ms: Some(2500), aspect_ratio: None,
            tags: Vec::new(), source: None,
        }
    }
    fn clip_tagged(id: &str, tags: &[&str]) -> Asset {
        Asset {
            id: id.into(), kind: AssetKind::Clip,
            path: format!("{id}.mp4").into(),
            duration_ms: Some(2500), aspect_ratio: None,
            tags: tags.iter().map(|s| s.to_string()).collect(),
            source: None,
        }
    }

    #[test]
    fn build_empty_returns_error() {
        let m = AssetMap::default();
        let b = Brief::default();
        let r = build_draft(&m, &b, 0);
        assert!(matches!(r, Err(BuildError::Empty(_))));
    }

    #[test]
    fn determinism_byte_identical_modulo_created_at() {
        let m = map_with(vec![clip("a"), clip("b"), clip("c")]);
        let b = Brief::default();
        let d1 = build_draft(&m, &b, 1000).unwrap();
        let d2 = build_draft(&m, &b, 9999).unwrap();

        // created_at differs by design.
        assert_ne!(d1.created_at, d2.created_at);

        // Everything else must be byte-identical when serialised.
        let mut a = d1.clone(); a.created_at = 0;
        let mut b_ = d2.clone(); b_.created_at = 0;
        assert_eq!(serde_json::to_string(&a).unwrap(),
                   serde_json::to_string(&b_).unwrap(),
                   "draft should be deterministic modulo created_at");
        assert_eq!(d1.id, d2.id);
    }

    #[test]
    fn determinism_id_changes_when_inputs_change() {
        let m1 = map_with(vec![clip("a"), clip("b")]);
        let m2 = map_with(vec![clip("a"), clip("c")]);
        let b  = Brief::default();
        let id1 = build_draft(&m1, &b, 0).unwrap().id;
        let id2 = build_draft(&m2, &b, 0).unwrap().id;
        assert_ne!(id1, id2);
    }

    #[test]
    fn determinism_id_changes_when_brief_changes() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b1 = Brief::default();
        let b2 = Brief { duration_ms: Some(20000), ..Brief::default() };
        let id1 = build_draft(&m, &b1, 0).unwrap().id;
        let id2 = build_draft(&m, &b2, 0).unwrap().id;
        assert_ne!(id1, id2);
    }

    #[test]
    fn brief_scene_count_dictates_scene_vec_length() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { scene_count: Some(5), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        assert_eq!(d.scenes.len(), 5);
    }

    #[test]
    fn first_transition_is_hardcut() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(3), cut_cadence_ms: Some(2000), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        assert_eq!(d.transitions[0].kind, Transition::HardCut);
    }

    #[test]
    fn fast_cadence_uses_hardcuts_throughout() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(4), cut_cadence_ms: Some(500), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        for t in &d.transitions { assert_eq!(t.kind, Transition::HardCut); }
    }

    #[test]
    fn slow_cadence_uses_dissolves_after_first() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(3), cut_cadence_ms: Some(3000), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        assert_eq!(d.transitions[0].kind, Transition::HardCut);
        for t in &d.transitions[1..] { assert_eq!(t.kind, Transition::Dissolve); }
    }

    #[test]
    fn scene_sources_pull_from_clip_pool_in_id_order() {
        let m = map_with(vec![clip("c"), clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(3), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        // Sorted by id: a, b, c.
        if let SceneSource::Clip { asset_id, .. } = &d.scenes[0].source { assert_eq!(asset_id, "a"); } else { panic!(); }
        if let SceneSource::Clip { asset_id, .. } = &d.scenes[1].source { assert_eq!(asset_id, "b"); } else { panic!(); }
        if let SceneSource::Clip { asset_id, .. } = &d.scenes[2].source { assert_eq!(asset_id, "c"); } else { panic!(); }
    }

    #[test]
    fn scene_count_exceeding_clip_pool_loops() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief { scene_count: Some(5), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        assert_eq!(d.scenes.len(), 5);
        // Should reuse a, b, a, b, a — looping in id order.
        if let SceneSource::Clip { asset_id, .. } = &d.scenes[4].source { assert_eq!(asset_id, "a"); } else { panic!(); }
    }

    #[test]
    fn engine_version_stamped_on_draft() {
        let m = map_with(vec![clip("a")]);
        let b = Brief::default();
        let d = build_draft(&m, &b, 0).unwrap();
        assert_eq!(d.engine_version, ENGINE_VERSION);
    }

    #[test]
    fn aspect_ratios_propagate_to_draft() {
        let m = map_with(vec![clip("a")]);
        let b = Brief { aspect_ratios: vec!["9x16".into()], ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        assert_eq!(d.aspect_ratios, vec!["9x16".to_string()]);
    }

    #[test]
    fn role_tags_drive_scene_order_intro_first_cta_last() {
        // Single-clip-draft scenario regression: build_draft must
        // place intro-tagged clips first and cta-tagged clips last,
        // not sort them lexicographically by id.
        let m = map_with(vec![
            clip_tagged("cta-handoff",     &["cta", "person"]),
            clip_tagged("intro-storefront",&["intro", "wide"]),
            clip_tagged("product-detail",  &["product", "midground"]),
        ]);
        let b = Brief { scene_count: Some(3), duration_ms: Some(30_000), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let ids: Vec<_> = d.scenes.iter().filter_map(|s| match &s.source {
            SceneSource::Clip { asset_id, .. } => Some(asset_id.as_str()),
            _ => None,
        }).collect();
        assert_eq!(ids, vec!["intro-storefront", "product-detail", "cta-handoff"],
                   "intro-tagged clip should lead, cta-tagged clip should close");

        // And the per-scene role field should reflect what we picked.
        assert_eq!(d.scenes[0].role.as_deref(), Some("intro"));
        assert_eq!(d.scenes[2].role.as_deref(), Some("cta"));
    }

    #[test]
    fn role_weighted_durations_breathe_around_body() {
        // 30s across 3 role-tagged scenes must sum to 30s exactly,
        // body must be the longest, intro and cta tighter, and at
        // least two distinct duration values must appear (no more
        // monotonous 10/10/10 split).
        let m = map_with(vec![
            clip_tagged("intro-a",   &["intro"]),
            clip_tagged("body-b",    &["product"]),
            clip_tagged("cta-c",     &["cta"]),
        ]);
        let b = Brief { scene_count: Some(3), duration_ms: Some(30_000), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let durs: Vec<u32> = d.scenes.iter().map(|s| s.duration_ms).collect();
        assert_eq!(durs.iter().sum::<u32>(), 30_000, "must sum to target duration");
        assert!(durs[1] > durs[0], "body should be longer than intro");
        assert!(durs[1] > durs[2], "body should be longer than cta");
        let unique: std::collections::HashSet<_> = durs.iter().collect();
        assert!(unique.len() >= 2, "expected at least two distinct durations, got {:?}", durs);
    }

    #[test]
    fn role_distribution_preserves_determinism() {
        // Identical role-tagged inputs must produce byte-identical
        // drafts (modulo created_at). Catches non-deterministic
        // tweaks (random jitter, hashmap iteration, etc.).
        let m = map_with(vec![
            clip_tagged("intro-a", &["intro"]),
            clip_tagged("body-b",  &["product"]),
            clip_tagged("cta-c",   &["cta"]),
        ]);
        let b = Brief { scene_count: Some(3), duration_ms: Some(30_000), ..Brief::default() };
        let d1 = build_draft(&m, &b, 1).unwrap();
        let d2 = build_draft(&m, &b, 2).unwrap();
        let mut a = d1.clone(); a.created_at = 0;
        let mut c = d2.clone(); c.created_at = 0;
        assert_eq!(serde_json::to_string(&a).unwrap(),
                   serde_json::to_string(&c).unwrap());
    }

    #[test]
    fn tag_less_corpus_keeps_uniform_split() {
        // Without any narrative tags, the legacy uniform split
        // applies — so existing tag-less fixtures don't shift bytes.
        let m = map_with(vec![clip("a"), clip("b"), clip("c")]);
        let b = Brief { scene_count: Some(3), duration_ms: Some(30_000), ..Brief::default() };
        let d = build_draft(&m, &b, 0).unwrap();
        let durs: Vec<u32> = d.scenes.iter().map(|s| s.duration_ms).collect();
        assert_eq!(durs, vec![10_000, 10_000, 10_000]);
        for s in &d.scenes { assert!(s.role.is_none()); }
    }

    #[test]
    fn notes_record_heuristic_decisions() {
        let m = map_with(vec![clip("a"), clip("b")]);
        let b = Brief::default();
        let d = build_draft(&m, &b, 0).unwrap();
        assert!(d.notes.contains("scenes"));
        assert!(d.notes.contains("cadence"));
        assert!(d.notes.contains("duration"));
        assert!(d.notes.contains("aspect ratios"));
    }
}
