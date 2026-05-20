//! `gamut.image.*` tools — scene_still, hero_panels, composite, isolate.

use serde_json::{json, Value};

use super::{arg_str as s, push_flag as push, spawn_gamut, Tool, ToolRegistry, ToolResult};

pub fn register(r: &mut ToolRegistry) {
    r.register(SceneStill);
    r.register(HeroPanels);
    r.register(Composite);
    r.register(Isolate);
}

pub struct SceneStill;
impl Tool for SceneStill {
    fn name(&self) -> &str { "gamut.image.scene_still" }
    fn description(&self) -> &str {
        "Render a single still frame for a scene via a text-to-image backend (Fal flux / similar)."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["prompt", "out"],
            "properties": {
                "prompt": { "type": "string" },
                "out": { "type": "string" },
                "backend": { "type": "string" },
                "model": { "type": "string" },
                "image_size": { "type": "string", "description": "e.g. 1920x1080" },
                "seed": { "type": "integer" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let prompt = match s(args, "prompt") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `prompt`"),
        };
        let out = match s(args, "out") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "image".into(), "scene-still".into(),
            "--prompt".into(), prompt,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "model", "--model");
        push(&mut cmd, args, "image_size", "--image-size");
        push(&mut cmd, args, "seed", "--seed");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct HeroPanels;
impl Tool for HeroPanels {
    fn name(&self) -> &str { "gamut.image.hero_panels" }
    fn description(&self) -> &str {
        "Generate hero / cover panels from a storyboard."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["storyboard"],
            "properties": {
                "storyboard": { "type": "string" },
                "out_dir": { "type": "string" },
                "backend": { "type": "string" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let sb = match s(args, "storyboard") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `storyboard`"),
        };
        let mut cmd = vec!["storyboard".into(), "hero-panels".into(), "--storyboard".into(), sb];
        push(&mut cmd, args, "out_dir", "--out-dir");
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct Composite;
impl Tool for Composite {
    fn name(&self) -> &str { "gamut.image.composite" }
    fn description(&self) -> &str {
        "Composite multiple input images into one (background + foreground layers)."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["base", "out"],
            "properties": {
                "base": { "type": "string" },
                "overlay": { "type": "string" },
                "out": { "type": "string" },
                "mode": { "type": "string", "description": "normal | multiply | screen | overlay" },
                "opacity": { "type": "number" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let base = match s(args, "base") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `base`"),
        };
        let out = match s(args, "out") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "image".into(), "composite".into(),
            "--base".into(), base,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "overlay", "--overlay");
        push(&mut cmd, args, "mode", "--mode");
        push(&mut cmd, args, "opacity", "--opacity");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct Isolate;
impl Tool for Isolate {
    fn name(&self) -> &str { "gamut.image.isolate" }
    fn description(&self) -> &str {
        "Isolate a subject from a background (matte / cutout) via a backend."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["input", "out"],
            "properties": {
                "input": { "type": "string" },
                "out": { "type": "string" },
                "backend": { "type": "string" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let input = match s(args, "input") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `input`"),
        };
        let out = match s(args, "out") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "image".into(), "isolate".into(),
            "--input".into(), input,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}
