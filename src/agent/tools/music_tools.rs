//! `gamut.music.gen` + `gamut.dialogue.tts`.

use serde_json::{json, Value};

use super::{arg_str as s, push_flag as push, spawn_gamut, Tool, ToolRegistry, ToolResult};

pub fn register(r: &mut ToolRegistry) {
    r.register(MusicGen);
    r.register(DialogueTts);
}

pub struct MusicGen;
impl Tool for MusicGen {
    fn name(&self) -> &str { "gamut.music.gen" }
    fn description(&self) -> &str {
        "Generate a music track from a prompt + duration. Default backend is ElevenLabs Music."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["prompt", "out"],
            "properties": {
                "prompt": { "type": "string" },
                "out": { "type": "string" },
                "duration": { "type": "number", "description": "Seconds." },
                "backend": { "type": "string", "description": "elevenlabs | udio" },
                "model": { "type": "string" },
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
            "music".into(), "gen".into(),
            "--prompt".into(), prompt,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "duration", "--duration");
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "model", "--model");
        push(&mut cmd, args, "seed", "--seed");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}

pub struct DialogueTts;
impl Tool for DialogueTts {
    fn name(&self) -> &str { "gamut.dialogue.tts" }
    fn description(&self) -> &str {
        "Synthesize speech for a line of dialogue. Default backend is ElevenLabs."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["text", "out"],
            "properties": {
                "text": { "type": "string" },
                "out": { "type": "string", "description": "Output WAV / MP3 path." },
                "voice": { "type": "string" },
                "backend": { "type": "string" },
                "model": { "type": "string" },
                "rate": { "type": "number" },
                "stability": { "type": "number" },
                "dry_run": { "type": "boolean" }
            }
        })
    }
    fn dispatch(&self, args: &Value) -> ToolResult {
        let text = match s(args, "text") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `text`"),
        };
        let out = match s(args, "out") {
            Some(v) => v, None => return ToolResult::local_err(self.name(), "missing `out`"),
        };
        let mut cmd = vec![
            "dialogue".into(), "tts".into(),
            "--text".into(), text,
            "--out".into(), out,
        ];
        push(&mut cmd, args, "voice", "--voice");
        push(&mut cmd, args, "backend", "--backend");
        push(&mut cmd, args, "model", "--model");
        push(&mut cmd, args, "rate", "--rate");
        push(&mut cmd, args, "stability", "--stability");
        push(&mut cmd, args, "dry_run", "--dry-run");
        match spawn_gamut(&cmd) {
            Ok(out) => ToolResult::from_subprocess(self.name(), out),
            Err(e) => ToolResult::local_err(self.name(), e.to_string()),
        }
    }
}
