//! `gamut.render` + `verify` tools.

use serde_json::{json, Value};

use super::{arg_str as s, push_flag as push, spawn_gamut, Tool, ToolRegistry, ToolResult};

pub fn register(r: &mut ToolRegistry) {
    r.register(Render);
    r.register(Verify);
}

pub struct Render;
impl Tool for Render {
    fn name(&self) -> &str { "gamut.render" }
    fn description(&self) -> &str {
        "Render a JSON composition to MP4 (+ sidecar WAV if audio cues present). \
         Optionally sign with C2PA."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["comp"],
            "properties": {
                "comp": { "type": "string", "description": "Path to composition JSON." },
                "out": { "type": "string", "description": "Output MP4 path." },
                "sign_c2pa": { "type": "boolean" },
                "title": { "type": "string" },
                "author": { "type": "string" },
                "aspects": { "type": "string", "description": "Comma-separated aspects, e.g. `16:9,9:16`." }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let comp = match s(args, "comp") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `comp`"),
        };
        let mut cmd = vec!["render".into(), comp];
        push(&mut cmd, args, "out", "--out");
        push(&mut cmd, args, "sign_c2pa", "--sign-c2pa");
        push(&mut cmd, args, "title", "--title");
        push(&mut cmd, args, "author", "--author");
        push(&mut cmd, args, "aspects", "--aspects");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct Verify;
impl Tool for Verify {
    fn name(&self) -> &str { "verify" }
    fn description(&self) -> &str {
        "Lint a composition. Structural checks; --deep also renders mid-frames."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["comp"],
            "properties": {
                "comp": { "type": "string" },
                "deep": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let comp = match s(args, "comp") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `comp`"),
        };
        let mut cmd = vec!["verify".into(), comp];
        push(&mut cmd, args, "deep", "--deep");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}
