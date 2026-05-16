//! Cascade merge logic.
//!
//! Rules (per SPEC.md § Merge semantics):
//! - Objects deep-merge.
//! - Arrays replace by default.
//! - Keys prefixed with `+` append to the underlying array (real key without `+`).
//! - `null` at narrower scope clears the field.
//! - Scalars and mismatched types: overlay replaces base.

use serde_json::{Map, Value};

/// Merge `overlay` into `base`, returning the merged value. Overlay wins.
pub fn merge(base: Value, overlay: Value) -> Value {
    match (base, overlay) {
        (Value::Object(b), Value::Object(o)) => Value::Object(merge_objects(b, o)),
        (_, overlay) if overlay.is_null() => Value::Null,
        (_, overlay) => overlay,
    }
}

fn merge_objects(mut base: Map<String, Value>, overlay: Map<String, Value>) -> Map<String, Value> {
    for (key, val) in overlay {
        if let Some(real_key) = key.strip_prefix('+') {
            // Append-to-array semantics.
            let real_key = real_key.to_string();
            match (base.remove(&real_key), val) {
                (Some(Value::Array(mut existing)), Value::Array(extra)) => {
                    existing.extend(extra);
                    base.insert(real_key, Value::Array(existing));
                }
                (None, Value::Array(extra)) => {
                    base.insert(real_key, Value::Array(extra));
                }
                (Some(other), Value::Array(extra)) => {
                    // base wasn't an array; treat overlay as authoritative
                    base.insert(real_key, Value::Array(extra));
                    let _ = other;
                }
                (_, other) => {
                    // overlay wasn't an array; just set the value
                    base.insert(real_key, other);
                }
            }
            continue;
        }

        if val.is_null() {
            base.remove(&key);
            continue;
        }

        let merged = match base.remove(&key) {
            Some(existing) => merge(existing, val),
            None => val,
        };
        base.insert(key, merged);
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deep_merges_objects() {
        let base = json!({ "palette": { "page": "#000", "fg": "#fff" } });
        let over = json!({ "palette": { "fg": "#eee", "accent": "#7df9ff" } });
        let out = merge(base, over);
        assert_eq!(
            out,
            json!({ "palette": { "page": "#000", "fg": "#eee", "accent": "#7df9ff" } })
        );
    }

    #[test]
    fn arrays_replace_by_default() {
        let base = json!({ "ratios": ["9:16", "16:9"] });
        let over = json!({ "ratios": ["1:1"] });
        assert_eq!(merge(base, over), json!({ "ratios": ["1:1"] }));
    }

    #[test]
    fn plus_prefix_appends_arrays() {
        let base = json!({ "ratios": ["9:16", "16:9"] });
        let over = json!({ "+ratios": ["1:1"] });
        assert_eq!(merge(base, over), json!({ "ratios": ["9:16", "16:9", "1:1"] }));
    }

    #[test]
    fn plus_prefix_creates_array_if_missing() {
        let base = json!({});
        let over = json!({ "+ratios": ["1:1"] });
        assert_eq!(merge(base, over), json!({ "ratios": ["1:1"] }));
    }

    #[test]
    fn null_clears_field() {
        let base = json!({ "audio": { "vo_lufs": -16 } });
        let over = json!({ "audio": null });
        assert_eq!(merge(base, over), json!({}));
    }

    #[test]
    fn scalar_replaces() {
        let base = json!({ "pacing": { "default": "medium" } });
        let over = json!({ "pacing": { "default": "fast" } });
        assert_eq!(merge(base, over), json!({ "pacing": { "default": "fast" } }));
    }

    #[test]
    fn unknown_keys_preserved() {
        let base = json!({ "x-team": { "custom": "value" } });
        let over = json!({ "x-team": { "extra": 1 } });
        assert_eq!(
            merge(base, over),
            json!({ "x-team": { "custom": "value", "extra": 1 } })
        );
    }
}
