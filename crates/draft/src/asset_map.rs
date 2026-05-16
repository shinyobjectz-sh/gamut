//! Asset map — the project's catalogue of clips, stills, audio,
//! identities, brand kit, and prior gen receipts. Lives at the project
//! root in `claude.md` (JSONC; comments and trailing commas allowed
//! because humans edit it). Drafting reads this; an out-of-band asset-
//! map agent writes it.
//!
//! Schema versioning:
//!   - `version` field is mandatory but the reader accepts older
//!     versions (degrades gracefully). Missing keys read as defaults
//!     (empty arrays) — a draft built against a partial map produces
//!     draft-level errors for unresolved references, not crashes.
//!
//! See: docs/COMPOSITIONAL_QUERY_PRD.md > 'Drafting > The asset map (contract)'.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CURRENT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AssetMap {
    /// Schema version. Defaults to 0 ("pre-versioned") so older files
    /// parse — the reader handles both.
    #[serde(default)]
    pub version: u32,

    #[serde(default)]
    pub assets: Vec<Asset>,

    #[serde(default)]
    pub identities: Vec<Identity>,

    #[serde(default)]
    pub music: Vec<MusicRef>,

    #[serde(default)]
    pub brand: BrandKit,

    /// Receipts from prior gen runs. Keyed by bundle hash; the agent
    /// uses this as the gen cache (see PRD §Generative > Provider
    /// receipts).
    #[serde(default)]
    pub generated: HashMap<String, GenReceiptStub>,

    /// Free-form project notes — passes through unchanged.
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub id:       String,
    pub kind:     AssetKind,
    pub path:     PathBuf,
    #[serde(default)]
    pub duration_ms: Option<u32>,
    #[serde(default)]
    pub aspect_ratio: Option<String>,
    #[serde(default)]
    pub tags:     Vec<String>,
    /// Free-form provenance: where the asset came from (pexels query,
    /// uploaded path, gen receipt id, etc.). Drafting doesn't parse
    /// this — it's a human-readable trail.
    #[serde(default)]
    pub source:   Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Clip,
    Still,
    Audio,
    Generated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub kind: IdentityKind,
    /// Reference asset id — must resolve in `assets[]` for drafting.
    pub reference_asset_id: String,
    /// Optional CLIP image embedding (base64 of the f32 bytes). When
    /// present, drafting threads this into RefCond / ControlVid gen
    /// calls as the IP-Adapter style ref.
    #[serde(default)]
    pub clip_embedding_b64: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IdentityKind { Person, Product, Location, Style }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicRef {
    pub asset_id: String,
    pub bpm:      Option<f32>,
    pub mood:     Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BrandKit {
    /// Brand palette as hex strings (`"#RRGGBB"`). Empty = no brand
    /// constraints; consumers pick neutrals.
    #[serde(default)]
    pub palette: Vec<String>,
    #[serde(default)]
    pub fonts:   Vec<FontRef>,
    /// Voice / tone hints for the agent (terse / formal / playful).
    #[serde(default)]
    pub voice:   Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontRef {
    pub family:    String,
    pub weight:    Option<String>,
    pub file_path: Option<PathBuf>,
}

/// Persisted form of a `GenReceipt` (the runtime type lives in
/// `provider.rs`; this is what lands on disk in `claude.md`'s
/// `generated{}` map). Older asset maps may have any subset of the
/// optional fields — `#[serde(default)]` keeps them parsing.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct GenReceiptStub {
    pub provider:    String,
    pub model:       String,
    pub seed:        u64,
    pub bytes_path:  String,
    pub cost_usd:    f64,
    pub generated_at: i64,

    /// Hex-encoded SHA-256 of the (structural + semantic + temporal +
    /// identity) inputs. The cache key. Empty string in older receipts.
    #[serde(default)]
    pub bundle_hash_hex: String,

    /// Generated duration in milliseconds.
    #[serde(default)]
    pub duration_ms: u32,

    /// License tier captured at gen-time. Default Unknown for
    /// backwards-compat with receipts written before P3.12g.
    #[serde(default)]
    pub license:  crate::gen_types::LicenseTier,

    /// The prompt the gen ran against. Lets license + cost audits
    /// surface what was generated without re-fetching.
    #[serde(default)]
    pub prompt:   String,
}

#[derive(Debug, Error)]
pub enum AssetMapError {
    #[error("io error reading {path:?}: {source}")]
    Io { path: PathBuf, #[source] source: std::io::Error },

    #[error("jsonc parse error: {0}")]
    Parse(String),

    #[error("schema error: {0}")]
    Schema(String),
}

/// Read an asset map from a file path. Accepts JSONC (comments, trailing
/// commas). Returns the typed AssetMap; missing optional keys default
/// per the type defaults.
pub fn read_from_path(path: impl AsRef<Path>) -> Result<AssetMap, AssetMapError> {
    let path = path.as_ref();
    let bytes = std::fs::read_to_string(path)
        .map_err(|e| AssetMapError::Io { path: path.to_path_buf(), source: e })?;
    parse_jsonc(&bytes)
}

/// Parse an asset map from a JSON5 string. JSON5 accepts comments,
/// trailing commas, and unquoted keys — humans edit `claude.md`.
pub fn parse_jsonc(src: &str) -> Result<AssetMap, AssetMapError> {
    json5::from_str::<AssetMap>(src).map_err(|e| {
        let s = e.to_string();
        // Surface schema errors (type mismatches) distinctly from
        // parse errors (syntax). json5 lumps them together; we
        // discriminate on the message text.
        if s.contains("expected") || s.contains("invalid type")
           || s.contains("missing field") {
            AssetMapError::Schema(s)
        } else {
            AssetMapError::Parse(s)
        }
    })
}

/// Validate that all id references inside the asset map resolve to
/// existing assets. Returns one error per dangling reference (not a
/// short-circuit) so the agent can fix all of them in one pass.
///
/// Drafting calls this before producing a Draft so dangling references
/// surface as a draft-level error, not a crash at render time.
pub fn validate_references(map: &AssetMap) -> Vec<String> {
    use std::collections::HashSet;
    let asset_ids: HashSet<&str> = map.assets.iter().map(|a| a.id.as_str()).collect();
    let mut errors = Vec::new();

    for ident in &map.identities {
        if !asset_ids.contains(ident.reference_asset_id.as_str()) {
            errors.push(format!(
                "identity '{}' references asset '{}' which is not in assets[]",
                ident.name, ident.reference_asset_id,
            ));
        }
    }
    for music in &map.music {
        if !asset_ids.contains(music.asset_id.as_str()) {
            errors.push(format!(
                "music entry references asset '{}' which is not in assets[]",
                music.asset_id,
            ));
        }
    }
    errors
}

/// Lookup helper: find an asset by id in O(1) via a built-from-Vec
/// index. The asset map is small enough (a few hundred assets per
/// project, max) that we don't bother memoising; build per-call.
pub fn asset_index(map: &AssetMap) -> HashMap<&str, &Asset> {
    map.assets.iter().map(|a| (a.id.as_str(), a)).collect()
}

/// Apply forward-compatible coercions for older asset-map versions.
/// New schema fields are added with defaults; old fields that drop
/// out continue to parse (because serde ignores unknown fields by
/// default). This function exists so version-specific fixups land
/// in one place.
pub fn upgrade_in_place(map: &mut AssetMap) {
    // version 0 → 1: nothing to do (the only difference is the version
    // field itself); just stamp the current version.
    if map.version == 0 {
        map.version = CURRENT_VERSION;
    }
    // Future migrations dispatch here.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_minimal_asset_map() {
        let src = r#"{ "version": 1 }"#;
        let m = parse_jsonc(src).expect("minimal map should parse");
        assert_eq!(m.version, 1);
        assert!(m.assets.is_empty());
        assert!(m.identities.is_empty());
    }

    #[test]
    fn parse_jsonc_with_comments_and_trailing_commas() {
        let src = r#"{
            // top-level project metadata
            "version": 1,
            "assets": [
                {
                    "id": "hero-clip",
                    "kind": "clip",
                    "path": "footage/hero.mp4",
                    "duration_ms": 5000,
                    "tags": ["hero", "wide"],   // trailing comma OK
                },
            ],
        }"#;
        let m = parse_jsonc(src).expect("jsonc should parse");
        assert_eq!(m.assets.len(), 1);
        assert_eq!(m.assets[0].id, "hero-clip");
        assert_eq!(m.assets[0].kind, AssetKind::Clip);
        assert_eq!(m.assets[0].duration_ms, Some(5000));
        assert_eq!(m.assets[0].tags, vec!["hero", "wide"]);
    }

    #[test]
    fn pre_versioned_map_parses_with_default_version_zero() {
        let src = r#"{
            "assets": [
                { "id": "a", "kind": "still", "path": "s.png" }
            ]
        }"#;
        let mut m = parse_jsonc(src).expect("pre-versioned map should parse");
        assert_eq!(m.version, 0);
        upgrade_in_place(&mut m);
        assert_eq!(m.version, CURRENT_VERSION);
    }

    #[test]
    fn missing_optional_keys_default_gracefully() {
        let src = r#"{ "version": 1 }"#;
        let m = parse_jsonc(src).unwrap();
        assert!(m.notes.is_none());
        assert!(m.brand.palette.is_empty());
        assert!(m.brand.voice.is_none());
        assert!(m.generated.is_empty());
    }

    #[test]
    fn unknown_keys_dont_break_parse() {
        // Forward compat: serde ignores unknown fields by default.
        let src = r#"{
            "version": 1,
            "experimental_field": { "foo": "bar" },
            "another_unknown": [1, 2, 3]
        }"#;
        let m = parse_jsonc(src).expect("unknown keys must not break parse");
        assert_eq!(m.version, 1);
    }

    #[test]
    fn validate_dangling_identity_reference() {
        let src = r#"{
            "version": 1,
            "assets": [{ "id": "real-asset", "kind": "still", "path": "x.png" }],
            "identities": [
                { "name": "protagonist", "kind": "person",
                  "reference_asset_id": "missing-asset" }
            ]
        }"#;
        let m = parse_jsonc(src).unwrap();
        let errs = validate_references(&m);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("protagonist"));
        assert!(errs[0].contains("missing-asset"));
    }

    #[test]
    fn validate_dangling_music_reference() {
        let src = r#"{
            "version": 1,
            "assets": [],
            "music": [{ "asset_id": "no-such-track" }]
        }"#;
        let m = parse_jsonc(src).unwrap();
        let errs = validate_references(&m);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("no-such-track"));
    }

    #[test]
    fn validate_clean_map_returns_empty_errors() {
        let src = r#"{
            "version": 1,
            "assets": [
                { "id": "a", "kind": "still", "path": "a.png" },
                { "id": "b", "kind": "audio", "path": "b.wav" }
            ],
            "identities": [
                { "name": "p", "kind": "person", "reference_asset_id": "a" }
            ],
            "music": [{ "asset_id": "b", "bpm": 120.0 }]
        }"#;
        let m = parse_jsonc(src).unwrap();
        assert!(validate_references(&m).is_empty());
    }

    #[test]
    fn asset_index_lookup() {
        let src = r#"{
            "version": 1,
            "assets": [
                { "id": "alpha", "kind": "clip", "path": "a.mp4" },
                { "id": "beta",  "kind": "still", "path": "b.png" }
            ]
        }"#;
        let m = parse_jsonc(src).unwrap();
        let idx = asset_index(&m);
        assert!(idx.contains_key("alpha"));
        assert!(idx.contains_key("beta"));
        assert_eq!(idx["alpha"].kind, AssetKind::Clip);
    }

    #[test]
    fn brand_kit_round_trip() {
        let src = r##"{
            "version": 1,
            "brand": {
                "palette": ["#FF0000", "#0F0F0F"],
                "voice": "playful",
                "fonts": [
                    { "family": "Inter", "weight": "Bold" }
                ]
            }
        }"##;
        let m = parse_jsonc(src).unwrap();
        assert_eq!(m.brand.palette, vec!["#FF0000", "#0F0F0F"]);
        assert_eq!(m.brand.voice.as_deref(), Some("playful"));
        assert_eq!(m.brand.fonts[0].family, "Inter");
    }

    #[test]
    fn read_from_path_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude.md");
        std::fs::write(&path, r#"{
            // sample project
            "version": 1,
            "assets": [
                { "id": "x", "kind": "clip", "path": "x.mp4", "tags": ["intro"] }
            ]
        }"#).unwrap();
        let m = read_from_path(&path).expect("file read should succeed");
        assert_eq!(m.assets.len(), 1);
        assert_eq!(m.assets[0].tags, vec!["intro"]);
    }

    #[test]
    fn malformed_jsonc_returns_error() {
        // Type-mismatched payload must fail; we don't pin which
        // error variant (Parse vs Schema) since json5 lumps some
        // type errors under "parsing".
        let src = r#"{ "version": "not a number" }"#;
        let res = parse_jsonc(src);
        assert!(res.is_err(), "type-mismatched JSONC must fail");
    }

    #[test]
    fn syntactically_broken_input_fails() {
        let src = "{ this is not even close to JSON";
        assert!(parse_jsonc(src).is_err());
    }

    #[test]
    fn generated_receipts_round_trip() {
        let src = r#"{
            "version": 1,
            "generated": {
                "abc123": {
                    "provider": "fal",
                    "model": "kling-1.6",
                    "seed": 42,
                    "bytes_path": "./generated/abc123.mp4",
                    "cost_usd": 0.42,
                    "generated_at": 1750000000
                }
            }
        }"#;
        let m = parse_jsonc(src).unwrap();
        let r = m.generated.get("abc123").expect("receipt should be present");
        assert_eq!(r.provider, "fal");
        assert_eq!(r.seed, 42);
        assert!((r.cost_usd - 0.42).abs() < 1e-9);
    }
}
