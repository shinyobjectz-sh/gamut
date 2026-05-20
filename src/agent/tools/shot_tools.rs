//! `gamut.shot.*` tools — edit, txt2vid, img2vid, refine_face, upscale.
//!
//! All five spawn the gamut binary with `shot <verb> ...`. Schemas
//! mirror the clap definitions in `bin/gamut.rs` for the corresponding
//! ShotOp variant. Hand-rolled — we don't try to auto-generate from
//! clap (too brittle).

use serde_json::{json, Value};

use super::{arg_str as s, push_flag as push, spawn_gamut, Tool, ToolRegistry, ToolResult};

pub fn register(r: &mut ToolRegistry) {
    r.register(ShotEdit);
    r.register(ShotTxt2Vid);
    r.register(ShotImg2Vid);
    r.register(ShotRefineFace);
    r.register(ShotUpscale);
}

pub struct ShotEdit;
impl Tool for ShotEdit {
    fn name(&self) -> &str { "gamut.shot.edit" }
    fn description(&self) -> &str {
        "Plan/execute/review edit of a rendered shot (.mp4) or scene (.html). \
         Pass a natural-language `intent` describing the change."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["input", "intent"],
            "properties": {
                "input": { "type": "string", "description": "Path to the .mp4 or scene .html." },
                "intent": { "type": "string", "description": "Plain-English edit instruction." },
                "out": { "type": "string", "description": "Output .mp4 path (defaults beside input)." },
                "report": { "type": "string", "description": "Report JSON path." },
                "max_attempts": { "type": "integer", "minimum": 1, "maximum": 8 },
                "max_cost": { "type": "number", "description": "USD budget cap." },
                "pass_threshold": { "type": "number" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let input = match s(args, "input") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `input`"),
        };
        let intent = match s(args, "intent") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `intent`"),
        };
        let mut cmd = vec!["shot".into(), "edit".into(), input, "--intent".into(), intent];
        push(&mut cmd, args, "out", "--out");
        push(&mut cmd, args, "report", "--report");
        push(&mut cmd, args, "max_attempts", "--max-attempts");
        push(&mut cmd, args, "max_cost", "--max-cost");
        push(&mut cmd, args, "pass_threshold", "--pass-threshold");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct ShotTxt2Vid;
impl Tool for ShotTxt2Vid {
    fn name(&self) -> &str { "gamut.shot.txt2vid" }
    fn description(&self) -> &str {
        "Generate a short video clip from a text prompt via a backend \
         (Fal / Veo). Returns the produced .mp4 path."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["prompt", "out"],
            "properties": {
                "prompt": { "type": "string" },
                "out": { "type": "string" },
                "backend": { "type": "string", "description": "fal | veo (default fal)." },
                "model": { "type": "string" },
                "aspect": { "type": "string", "description": "16:9, 9:16, 1:1." },
                "duration": { "type": "number", "description": "Seconds." },
                "seed": { "type": "integer" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let prompt = match s(args, "prompt") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `prompt`"),
        };
        let out = match s(args, "out") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "shot".into(), "txt2vid".into(),
            "--prompt".into(), prompt,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "model", "--model");
        push(&mut cmd, args, "aspect", "--aspect");
        push(&mut cmd, args, "duration", "--duration");
        push(&mut cmd, args, "seed", "--seed");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct ShotImg2Vid;
impl Tool for ShotImg2Vid {
    fn name(&self) -> &str { "gamut.shot.img2vid" }
    fn description(&self) -> &str {
        "Animate a still image into a short video clip via a backend (Fal Kling / Runway)."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["image", "out"],
            "properties": {
                "image": { "type": "string", "description": "Source image (PNG/JPG)." },
                "out": { "type": "string" },
                "prompt": { "type": "string", "description": "Motion guidance." },
                "backend": { "type": "string" },
                "model": { "type": "string" },
                "duration": { "type": "number" },
                "seed": { "type": "integer" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let image = match s(args, "image") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `image`"),
        };
        let out = match s(args, "out") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "shot".into(), "img2vid".into(),
            "--image".into(), image,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "prompt", "--prompt");
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "model", "--model");
        push(&mut cmd, args, "duration", "--duration");
        push(&mut cmd, args, "seed", "--seed");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct ShotRefineFace;
impl Tool for ShotRefineFace {
    fn name(&self) -> &str { "gamut.shot.refine_face" }
    fn description(&self) -> &str {
        "Refine faces in a video using a face-restoration backend."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["input", "out"],
            "properties": {
                "input": { "type": "string" },
                "out": { "type": "string" },
                "strength": { "type": "number", "minimum": 0, "maximum": 1 },
                "backend": { "type": "string" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let input = match s(args, "input") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `input`"),
        };
        let out = match s(args, "out") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "shot".into(), "refine-face".into(),
            "--input".into(), input,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "strength", "--strength");
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct ShotUpscale;
impl Tool for ShotUpscale {
    fn name(&self) -> &str { "gamut.shot.upscale" }
    fn description(&self) -> &str {
        "Upscale a video (e.g. 720→1080, 1080→4K) via a backend model."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["input", "out"],
            "properties": {
                "input": { "type": "string" },
                "out": { "type": "string" },
                "target": { "type": "string", "description": "720p | 1080p | 4k" },
                "model": { "type": "string" },
                "backend": { "type": "string" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let input = match s(args, "input") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `input`"),
        };
        let out = match s(args, "out") {
            Some(v) => v,
            None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "shot".into(), "upscale".into(),
            "--input".into(), input,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "target", "--target");
        push(&mut cmd, args, "model", "--model");
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_edit_schema_valid() {
        let t = ShotEdit;
        let schema = t.parameters_schema();
        assert_eq!(schema["type"], "object");
        let req = schema["required"].as_array().unwrap();
        assert!(req.iter().any(|v| v == "input"));
        assert!(req.iter().any(|v| v == "intent"));
    }

    #[test]
    fn shot_edit_missing_intent_errors() {
        let t = ShotEdit;
        let r = t.dispatch(&json!({"input": "foo.mp4"}));
        assert!(!r.ok);
        assert!(r.summary.contains("intent"));
    }
}
