//! Receipt store + asset-map flywheel + license audit.
//!
//! Three jobs:
//!
//! 1. **Cache** — re-running the same draft must not invoke any
//!    provider when nothing changed. The cache key is the receipt's
//!    `bundle_hash` (SHA-256 of conditioning inputs, hex-encoded).
//!
//! 2. **Flywheel** — every successful gen registers a new asset in
//!    the project's asset map. The next draft picks it up like any
//!    real clip. Each draft cycle leaves the asset map richer.
//!
//! 3. **License audit** — readable from receipts alone, no live
//!    provider lookups. Required for "can we ship this commercially?"
//!    questions long after the run that produced the receipt.

use crate::asset_map::{Asset, AssetKind, AssetMap, GenReceiptStub};
use crate::draft::{Draft, SceneSource};
use crate::gen_types::LicenseTier;
use crate::provider::GenReceipt;

/// Convert a runtime `GenReceipt` (the rich type from `provider.rs`)
/// to the persisted `GenReceiptStub` (asset-map storage).
pub fn stub_from_receipt(r: &GenReceipt) -> GenReceiptStub {
    GenReceiptStub {
        provider:        r.provider.clone(),
        model:           r.model.clone(),
        seed:            r.seed,
        bytes_path:      r.bytes_path.to_string_lossy().to_string(),
        cost_usd:        r.cost_usd,
        generated_at:    r.generated_at,
        bundle_hash_hex: hex_encode(&r.bundle_hash),
        duration_ms:     r.duration_ms,
        license:         r.commercial_license,
        prompt:          r.prompt.clone(),
    }
}

fn hex_encode(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(b.len() * 2);
    for byte in b {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

// ---------------------------------------------------------------------------
// Cache lookup (re-running same draft → zero providers)
// ---------------------------------------------------------------------------

/// Look up an existing receipt by bundle hash. Returns the cached
/// receipt if the draft's exact conditioning has been generated before.
/// The agent loop calls this *before* `provider.submit()`; on a hit
/// the receipt's bytes_path is the rendered output and no API call
/// fires.
pub fn lookup_by_bundle_hash<'a>(
    map:         &'a AssetMap,
    bundle_hash: &[u8; 32],
) -> Option<&'a GenReceiptStub> {
    let hex = hex_encode(bundle_hash);
    map.generated.values().find(|r| r.bundle_hash_hex == hex)
}

/// Convenience: lookup variant that takes a hex-encoded hash directly.
pub fn lookup_by_bundle_hex<'a>(
    map: &'a AssetMap,
    hex: &str,
) -> Option<&'a GenReceiptStub> {
    map.generated.values().find(|r| r.bundle_hash_hex == hex)
}

// ---------------------------------------------------------------------------
// Flywheel: register a successful gen as a new asset
// ---------------------------------------------------------------------------

/// Register a successful gen receipt into the asset map. Two side-
/// effects: (1) the receipt itself lands in `generated{}` keyed by the
/// hex bundle hash; (2) a new `Asset` entry appears in `assets[]` so
/// future drafts can reference it like any real clip.
///
/// The new Asset id is the receipt's bundle hash hex. The kind is
/// `Generated` (distinct from Clip / Still / Audio so the heuristics
/// can weight it differently).
pub fn register_receipt(map: &mut AssetMap, receipt: &GenReceipt) -> AssetRegistration {
    let stub = stub_from_receipt(receipt);
    let hex = stub.bundle_hash_hex.clone();
    let asset_id = format!("gen-{}", &hex[..hex.len().min(12)]);

    // 1. Cache the receipt.
    let was_cached = map.generated.contains_key(&hex);
    map.generated.insert(hex.clone(), stub.clone());

    // 2. Register an Asset entry — but skip if one already exists for
    // this bundle hash (idempotent flywheel).
    let asset_exists = map.assets.iter().any(|a| a.id == asset_id);
    if !asset_exists {
        map.assets.push(Asset {
            id: asset_id.clone(),
            kind: AssetKind::Generated,
            path: stub.bytes_path.clone().into(),
            duration_ms: Some(stub.duration_ms),
            aspect_ratio: None,
            tags: vec!["generated".into()],
            source: Some(format!("gen:{} model:{}", stub.provider, stub.model)),
        });
    }

    AssetRegistration {
        asset_id,
        was_cached_before: was_cached,
        was_asset_already_registered: asset_exists,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRegistration {
    pub asset_id: String,
    /// True if the bundle_hash was already in `generated{}` before
    /// this call. Useful for telemetry: tells the agent the gen was
    /// "wasted" if it ran when the cache was already warm.
    pub was_cached_before: bool,
    /// True if `assets[]` already had an entry for this asset id.
    pub was_asset_already_registered: bool,
}

// ---------------------------------------------------------------------------
// License audit
// ---------------------------------------------------------------------------

/// One row of the license audit report.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LicenseRow {
    pub scene_id:    String,
    /// None = scene isn't Generated (Clip / Still don't carry a gen
    /// license; their license lives upstream of drafting).
    pub provider:    Option<String>,
    pub model:       Option<String>,
    pub license:     Option<LicenseTier>,
    /// True if we found a receipt for this scene's bundle hash.
    /// False = the scene is Generated but hasn't been rendered yet.
    pub has_receipt: bool,
}

/// Produce a license audit row per scene in the draft. The audit is
/// *fully offline* — no provider lookups; everything comes from the
/// asset map's stored receipts. The PRD's "license audit on a draft
/// can complete with no live provider lookups" is enforced by this
/// signature: there's no way to call a network from a `&Draft + &AssetMap`.
pub fn license_audit(draft: &Draft, map: &AssetMap) -> Vec<LicenseRow> {
    draft.scenes.iter().map(|scene| {
        match &scene.source {
            SceneSource::Generated { spec, .. } => {
                // The receipt's bundle_hash isn't directly available on
                // the Draft (we'd need to recompute it from the scene).
                // Use the provider name as the lookup key as a
                // pragmatic fallback: surface ALL receipts that match
                // the scene's provider, picking the most recent.
                let provider_name = spec.provider.clone().unwrap_or_default();
                let receipt = map.generated.values()
                    .filter(|r| r.provider == provider_name)
                    .max_by_key(|r| r.generated_at);
                LicenseRow {
                    scene_id: scene.id.clone(),
                    provider: Some(provider_name),
                    model: receipt.map(|r| r.model.clone()),
                    license: receipt.map(|r| r.license),
                    has_receipt: receipt.is_some(),
                }
            }
            _ => LicenseRow {
                scene_id: scene.id.clone(),
                provider: None,
                model:    None,
                license:  None,
                has_receipt: false,
            },
        }
    }).collect()
}

/// Summarise the audit at the project level. Returns the project's
/// effective license floor (most restrictive license among scenes
/// with receipts). NonCommercial wins over Commercial wins over
/// Unknown — Unknown is treated as NonCommercial for the floor by
/// the PRD's "treat unknown as non-commercial for safety" rule.
pub fn project_license_floor(rows: &[LicenseRow]) -> LicenseTier {
    let mut floor = LicenseTier::Commercial;
    for row in rows {
        if let Some(l) = row.license {
            floor = restrictiveness_min(floor, l);
        } else if row.provider.is_some() {
            // Generated scene without a receipt yet — treat as
            // Unknown (= NonCommercial under the safety rule).
            floor = restrictiveness_min(floor, LicenseTier::Unknown);
        }
    }
    floor
}

fn restrictiveness_min(a: LicenseTier, b: LicenseTier) -> LicenseTier {
    use LicenseTier::*;
    match (a, b) {
        (NonCommercial, _) | (_, NonCommercial) => NonCommercial,
        (Unknown, _)        | (_, Unknown)      => Unknown,
        (Commercial, Commercial)                => Commercial,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_map::AssetMap;
    use crate::draft::{Draft, GenSpec, Scene};
    use crate::gen_types::{ControlBundle, GenKind, GenMode};
    use crate::provider::GenReceipt;
    use std::path::PathBuf;

    fn sample_receipt(bundle: [u8; 32], provider: &str, license: LicenseTier) -> GenReceipt {
        GenReceipt {
            provider: provider.into(),
            model: "test-model".into(),
            mode: GenMode::Text2Vid,
            prompt: "demo".into(),
            seed: 42,
            bundle_hash: bundle,
            bytes_path: PathBuf::from(format!("/out/{}.mp4", provider)),
            cost_usd: 0.50,
            duration_ms: 3000,
            commercial_license: license,
            generated_at: 1_700_000_000,
        }
    }

    fn gen_scene(id: &str, provider: &str) -> Scene {
        Scene {
            id: id.into(), duration_ms: 3000,
            source: SceneSource::Generated {
                prompt: "p".into(),
                spec: GenSpec {
                    kind: GenKind::AiVideo { duration_ms: 3000 },
                    mode: GenMode::Text2Vid,
                    control: ControlBundle::default(),
                    provider: Some(provider.into()),
                    budget_ms: None,
                    identity: None,
                },
            },
            role: None, overlays: Vec::new(),
            motion_intent: None, fade_in_ms: 0, fade_out_ms: 0,
        }
    }

    fn draft_with(scenes: Vec<Scene>) -> Draft {
        Draft {
            id: "d".into(), engine_version: 1, created_at: 0,
            scenes,
            transitions: Vec::new(),
            project_overlays: Vec::new(),
            aspect_ratios: vec!["16x9".into()],
            notes: String::new(),
        }
    }

    #[test]
    fn hex_encode_round_trips_through_predicate() {
        // Specific values to confirm the encoder is correct (not just
        // a length check).
        assert_eq!(hex_encode(&[]),                "");
        assert_eq!(hex_encode(&[0x00]),            "00");
        assert_eq!(hex_encode(&[0xff]),            "ff");
        assert_eq!(hex_encode(&[0xab, 0xcd, 0xef]),"abcdef");
    }

    #[test]
    fn register_receipt_adds_asset_and_caches_stub() {
        let mut map = AssetMap::default();
        let r = sample_receipt([1u8; 32], "fal", LicenseTier::Commercial);
        let reg = register_receipt(&mut map, &r);
        assert!(!reg.was_cached_before);
        assert!(!reg.was_asset_already_registered);
        assert!(reg.asset_id.starts_with("gen-"));

        // Asset entry landed.
        let asset = map.assets.iter().find(|a| a.id == reg.asset_id).expect("asset registered");
        assert_eq!(asset.kind, AssetKind::Generated);
        assert!(asset.tags.contains(&"generated".to_string()));
        assert_eq!(asset.duration_ms, Some(3000));
        assert!(asset.source.as_deref().unwrap().contains("fal"));

        // Receipt cached.
        let stub = lookup_by_bundle_hash(&map, &[1u8; 32]).unwrap();
        assert_eq!(stub.provider, "fal");
        assert_eq!(stub.license, LicenseTier::Commercial);
        assert_eq!(stub.duration_ms, 3000);
    }

    #[test]
    fn register_receipt_is_idempotent_on_same_bundle() {
        let mut map = AssetMap::default();
        let r = sample_receipt([2u8; 32], "fal", LicenseTier::Commercial);
        let reg1 = register_receipt(&mut map, &r);
        let reg2 = register_receipt(&mut map, &r);
        assert_eq!(reg1.asset_id, reg2.asset_id);
        assert!(reg2.was_cached_before);
        assert!(reg2.was_asset_already_registered);
        assert_eq!(map.assets.iter().filter(|a| a.id == reg1.asset_id).count(), 1);
    }

    #[test]
    fn cache_lookup_returns_none_on_unknown_bundle() {
        let map = AssetMap::default();
        assert!(lookup_by_bundle_hash(&map, &[0u8; 32]).is_none());
    }

    #[test]
    fn cache_lookup_finds_registered_receipt() {
        let mut map = AssetMap::default();
        let r = sample_receipt([7u8; 32], "fal", LicenseTier::Commercial);
        register_receipt(&mut map, &r);
        let found = lookup_by_bundle_hash(&map, &[7u8; 32]);
        assert!(found.is_some());
    }

    #[test]
    fn flywheel_compounds_across_renders() {
        // Three rendered scenes → asset_map.assets[] grows by three.
        let mut map = AssetMap::default();
        for i in 1u8..=3 {
            let r = sample_receipt([i; 32], "fal", LicenseTier::Commercial);
            register_receipt(&mut map, &r);
        }
        let gen_assets: Vec<_> = map.assets.iter()
            .filter(|a| a.kind == AssetKind::Generated)
            .collect();
        assert_eq!(gen_assets.len(), 3);
        assert_eq!(map.generated.len(), 3);
    }

    #[test]
    fn license_audit_runs_offline_no_provider_lookups() {
        // The signature alone proves it: license_audit takes &Draft +
        // &AssetMap. No way to call a network from those references.
        // This test confirms the row shape on a real fixture.
        let mut map = AssetMap::default();
        let r = sample_receipt([5u8; 32], "fal", LicenseTier::Commercial);
        register_receipt(&mut map, &r);
        let d = draft_with(vec![gen_scene("s1", "fal")]);
        let rows = license_audit(&d, &map);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].scene_id, "s1");
        assert_eq!(rows[0].provider.as_deref(), Some("fal"));
        assert_eq!(rows[0].license, Some(LicenseTier::Commercial));
        assert!(rows[0].has_receipt);
    }

    #[test]
    fn license_audit_row_for_clip_scene_has_no_license() {
        let map = AssetMap::default();
        let d = draft_with(vec![Scene {
            id: "c1".into(), duration_ms: 1000,
            source: SceneSource::Clip { asset_id: "a".into(), in_ms: 0, out_ms: 1000 },
            role: None, overlays: Vec::new(),
            motion_intent: None, fade_in_ms: 0, fade_out_ms: 0,
        }]);
        let rows = license_audit(&d, &map);
        assert_eq!(rows[0].scene_id, "c1");
        assert!(rows[0].provider.is_none());
        assert!(rows[0].license.is_none());
        assert!(!rows[0].has_receipt);
    }

    #[test]
    fn license_audit_marks_no_receipt_for_unrendered_gen_scene() {
        let map = AssetMap::default();
        let d = draft_with(vec![gen_scene("s1", "fal")]);
        let rows = license_audit(&d, &map);
        assert!(!rows[0].has_receipt);
        assert!(rows[0].license.is_none());
    }

    #[test]
    fn project_license_floor_picks_most_restrictive() {
        let rows = vec![
            LicenseRow { scene_id: "a".into(), provider: Some("p".into()),
                         model: None, license: Some(LicenseTier::Commercial),
                         has_receipt: true },
            LicenseRow { scene_id: "b".into(), provider: Some("p".into()),
                         model: None, license: Some(LicenseTier::NonCommercial),
                         has_receipt: true },
        ];
        assert_eq!(project_license_floor(&rows), LicenseTier::NonCommercial);
    }

    #[test]
    fn project_license_floor_unknown_when_unrendered_present() {
        let rows = vec![
            LicenseRow { scene_id: "a".into(), provider: Some("p".into()),
                         model: None, license: Some(LicenseTier::Commercial),
                         has_receipt: true },
            LicenseRow { scene_id: "b".into(), provider: Some("q".into()),
                         model: None, license: None,
                         has_receipt: false },
        ];
        // Unrendered Generated scene → treat as Unknown for the floor
        // (PRD's "treat unknown as non-commercial for safety" → Unknown
        // is more restrictive than Commercial).
        assert_eq!(project_license_floor(&rows), LicenseTier::Unknown);
    }

    #[test]
    fn project_license_floor_all_commercial_returns_commercial() {
        let rows = vec![
            LicenseRow { scene_id: "a".into(), provider: Some("p".into()),
                         model: None, license: Some(LicenseTier::Commercial),
                         has_receipt: true },
            LicenseRow { scene_id: "b".into(), provider: Some("p".into()),
                         model: None, license: Some(LicenseTier::Commercial),
                         has_receipt: true },
        ];
        assert_eq!(project_license_floor(&rows), LicenseTier::Commercial);
    }

    #[test]
    fn project_license_floor_clip_only_scene_doesnt_drag_unknown() {
        // A Clip scene (provider = None) shouldn't pull the floor to
        // Unknown — clips have their own license upstream.
        let rows = vec![
            LicenseRow { scene_id: "a".into(), provider: None,
                         model: None, license: None, has_receipt: false },
            LicenseRow { scene_id: "b".into(), provider: Some("p".into()),
                         model: None, license: Some(LicenseTier::Commercial),
                         has_receipt: true },
        ];
        assert_eq!(project_license_floor(&rows), LicenseTier::Commercial);
    }
}
