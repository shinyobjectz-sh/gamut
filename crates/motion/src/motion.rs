//! The `Motion` type: parsed front matter + body, plus typed accessors.

use crate::cascade;
use crate::error::MotionError;
use crate::parser;
use serde_json::{Map, Value};
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Motion {
    raw: Value,
    body: String,
}

impl Motion {
    pub fn empty() -> Self {
        Self {
            raw: Value::Object(Map::new()),
            body: String::new(),
        }
    }

    pub(crate) fn from_raw(raw: Value, body: String) -> Self {
        let raw = if raw.is_null() {
            Value::Object(Map::new())
        } else {
            raw
        };
        Self { raw, body }
    }

    pub(crate) fn into_raw(self) -> Value {
        self.raw
    }

    /// Parse a `MOTION.md` file. Does not follow `extends:` — use
    /// [`load_with_extends`] or [`crate::resolve`] for that.
    pub fn from_file(path: &Path) -> Result<Self, MotionError> {
        parser::parse_file(path)
    }

    /// Parse motion config out of an HTML composition's
    /// `<script type="application/yaml" id="motion">` block. Returns
    /// `Ok(None)` if the file exists but contains no such block.
    pub fn from_html_file(path: &Path) -> Result<Option<Self>, MotionError> {
        let text = std::fs::read_to_string(path).map_err(|e| MotionError::Io {
            path: path.to_path_buf(),
            source: e,
        })?;
        let Some(yaml) = parser::extract_inline_yaml(&text) else {
            return Ok(None);
        };
        let raw: Value = serde_yaml::from_str(&yaml).map_err(|e| MotionError::Yaml {
            path: path.to_path_buf(),
            source: e,
        })?;
        Ok(Some(Self::from_raw(raw, String::new())))
    }

    /// Merge `overlay` over `self`. Overlay wins.
    pub fn merge(self, overlay: Motion) -> Motion {
        let body = if overlay.body.trim().is_empty() {
            self.body
        } else {
            overlay.body
        };
        Motion {
            raw: cascade::merge(self.raw, overlay.raw),
            body,
        }
    }

    pub fn raw(&self) -> &Value {
        &self.raw
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    // ---- Typed accessors ----

    pub fn version(&self) -> Option<u64> {
        self.raw.get("version")?.as_u64()
    }

    pub fn name(&self) -> Option<&str> {
        self.raw.get("name")?.as_str()
    }

    pub fn description(&self) -> Option<&str> {
        self.raw.get("description")?.as_str()
    }

    pub fn feel(&self) -> Option<&str> {
        self.raw.get("feel")?.as_str()
    }

    pub fn extends(&self) -> Option<&str> {
        self.raw.get("extends")?.as_str()
    }

    pub fn inherits(&self) -> bool {
        self.raw
            .get("inherits")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }

    pub fn anti_patterns(&self) -> Vec<&str> {
        self.raw
            .get("anti_patterns")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default()
    }

    pub fn palette(&self) -> Option<&Map<String, Value>> {
        self.raw.get("palette")?.as_object()
    }

    pub fn style_named(&self) -> Option<&str> {
        self.raw.get("style")?.get("named")?.as_str()
    }

    pub fn pacing_default(&self) -> Option<&str> {
        self.raw.get("pacing")?.get("default")?.as_str()
    }

    pub fn pacing_cut_cadence_ms(&self) -> Option<u64> {
        self.raw.get("pacing")?.get("cut_cadence_ms")?.as_u64()
    }

    pub fn voiceover_voice_id(&self) -> Option<&str> {
        self.raw.get("voiceover")?.get("voice_id")?.as_str()
    }

    pub fn voiceover_speed(&self) -> Option<f64> {
        self.raw.get("voiceover")?.get("speed")?.as_f64()
    }

    pub fn voiceover_persona(&self) -> Option<&str> {
        self.raw.get("voiceover")?.get("persona")?.as_str()
    }

    pub fn aspect_ratios(&self) -> Vec<&str> {
        self.raw
            .get("composition")
            .and_then(|c| c.get("aspect_ratios"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default()
    }

    pub fn focal_points_min(&self) -> Option<u64> {
        self.raw
            .get("composition")?
            .get("focal_points_min")?
            .as_u64()
    }

    pub fn layers_min(&self) -> Option<u64> {
        self.raw.get("composition")?.get("layers_min")?.as_u64()
    }

    pub fn anchor_strategy(&self) -> Option<&str> {
        self.raw
            .get("composition")?
            .get("anchor_strategy")?
            .as_str()
    }

    pub fn transitions_default(&self) -> Option<&str> {
        self.raw.get("transitions")?.get("default")?.as_str()
    }

    pub fn generation_default_mode(&self) -> Option<&str> {
        self.raw.get("generation")?.get("default_mode")?.as_str()
    }

    pub fn generation_default_kind(&self) -> Option<&str> {
        self.raw.get("generation")?.get("default_kind")?.as_str()
    }

    /// Get a value at a dotted path (e.g., "captions.halo.opacity").
    pub fn get(&self, dotted_path: &str) -> Option<&Value> {
        let mut cur = &self.raw;
        for segment in dotted_path.split('.') {
            cur = cur.get(segment)?;
        }
        Some(cur)
    }
}
