//! Audio extraction.
//!
//! Two passes against the same source, run concurrently:
//!   1. Groq Whisper-large-v3       → word-timestamped transcription
//!   2. pyannote/speaker-diarization → speaker turns
//!
//! Then a third pass joins them: each whisper word/segment is assigned to
//! the diarization speaker whose interval most overlaps it.
//!
//! The Groq side is fully wired below. The pyannote side is stubbed —
//! easiest path is to call HF Inference API with the same audio file and
//! merge the result; local pyannote runs on Python which is more friction.

use crate::{types::{AudioSegment, AudioWord}, Config};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub struct AudioRunner {
    cfg:    Config,
    client: reqwest::Client,
}

#[derive(Serialize)]
pub struct AudioPayload {
    pub clip_id:         String,
    pub segments:        Vec<AudioSegment>,
    pub diar_confidence: f32,
}

impl AudioRunner {
    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            cfg:    cfg.clone(),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(300))
                .build()?,
        })
    }

    /// End-to-end: extract audio track → transcribe → diarize → join → ship.
    pub async fn process_clip(&self, source_path: &str) -> Result<AudioPayload> {
        let wav = self.extract_audio_track(source_path).await?;
        let transcript = self.groq_transcribe(&wav).await
            .context("groq whisper failed")?;
        let diarization = self.pyannote_diarize(&wav).await.unwrap_or_default();
        let segments = join_transcript_with_diarization(&transcript, &diarization);

        // Cleanup tempfile (best-effort).
        let _ = std::fs::remove_file(&wav);

        Ok(AudioPayload {
            clip_id:         derive_clip_id(source_path),
            segments,
            diar_confidence: if diarization.is_empty() { 0.0 } else { 0.85 },
        })
    }

    /// Use ffmpeg to pull a 16kHz mono WAV out of the source file.
    /// Whisper takes that natively; nothing else gets fed audio.
    async fn extract_audio_track(&self, source_path: &str) -> Result<PathBuf> {
        let out = std::env::temp_dir().join(format!(
            "reframe-{}.wav", uuid_short(),
        ));
        let src = source_path.to_owned();
        let dst = out.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            // TODO: replace with ffmpeg-next API call. Shell-out is fine for
            // v0 — the user already has ffmpeg installed (worker README).
            let status = std::process::Command::new("ffmpeg")
                .args(["-y", "-i", &src,
                       "-vn",
                       "-ac", "1",
                       "-ar", "16000",
                       "-acodec", "pcm_s16le"])
                .arg(&dst)
                .status()?;
            if !status.success() {
                return Err(anyhow!("ffmpeg exited with {status}"));
            }
            Ok(())
        }).await.context("ffmpeg task panicked")??;
        Ok(out)
    }

    /// Groq Whisper-large-v3 with word-level timestamps. Cheaper and
    /// faster than OpenAI's hosted Whisper.
    async fn groq_transcribe(&self, wav_path: &Path) -> Result<GroqResponse> {
        let bytes = tokio::fs::read(wav_path).await?;
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")?;

        let form = reqwest::multipart::Form::new()
            .text("model", "whisper-large-v3")
            .text("response_format", "verbose_json")
            .text("timestamp_granularities[]", "word")
            .text("timestamp_granularities[]", "segment")
            .part("file", part);

        let res = self.client
            .post("https://api.groq.com/openai/v1/audio/transcriptions")
            .bearer_auth(&self.cfg.groq_api_key)
            .multipart(form)
            .send().await?;
        let status = res.status();
        let text = res.text().await?;
        if !status.is_success() {
            return Err(anyhow!("groq {status}: {text}"));
        }
        let parsed: GroqResponse = serde_json::from_str(&text)
            .context("groq response did not match expected schema")?;
        Ok(parsed)
    }

    /// pyannote diarization via a Python subprocess (`tools/diarize.py`).
    /// One-shot per clip — pyannote's ~3 s startup is fine compared to
    /// the rest of an extraction pipeline. On any failure (missing
    /// Python, missing pyannote, missing HF token, model download fail)
    /// we log and return an empty Vec so the joiner falls back to
    /// single-speaker mode without breaking the rest of the run.
    async fn pyannote_diarize(&self, wav_path: &Path) -> Result<Vec<DiarTurn>> {
        let script = locate_diarize_script()?;
        let wav    = wav_path.to_path_buf();
        let token  = self.cfg.hf_token.clone();

        let output = tokio::task::spawn_blocking(move || -> Result<std::process::Output> {
            let py = python_binary();
            let out = std::process::Command::new(&py)
                .arg(&script)
                .arg(&wav)
                .env("HF_TOKEN", token)
                .output()
                .map_err(|e| anyhow!("spawning {} failed: {e}", py))?;
            Ok(out)
        }).await
            .map_err(|e| anyhow!("diarize task panicked: {e}"))??;

        if !output.status.success() {
            tracing::warn!(
                "pyannote diarize exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim(),
            );
            return Ok(Vec::new());
        }

        let parsed: DiarizeOutput = serde_json::from_slice(&output.stdout)
            .map_err(|e| anyhow!("parse diarize output: {e}"))?;
        if let Some(err) = parsed.error {
            tracing::warn!("pyannote: {err}");
            return Ok(Vec::new());
        }

        Ok(parsed.turns.into_iter().map(|t| DiarTurn {
            start_ms:   t.start_ms,
            end_ms:     t.end_ms,
            speaker_id: t.speaker_id,
        }).collect())
    }
}

#[derive(Deserialize)]
struct DiarizeOutput {
    #[serde(default)] turns: Vec<DiarizeTurn>,
    #[serde(default)] error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiarizeTurn {
    start_ms:   u64,
    end_ms:     u64,
    speaker_id: String,
}

/// Find tools/diarize.py — env override first, else relative to the
/// current working directory (dev), else next to the running binary
/// (release / sidecar bundle).
fn locate_diarize_script() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("REFRAME_DIARIZE_SCRIPT") {
        let path = PathBuf::from(p);
        if path.exists() { return Ok(path); }
    }
    let candidates = [
        PathBuf::from("tools/diarize.py"),
        PathBuf::from("packages/gamut/crates/vsl/tools/diarize.py"),
        std::env::current_exe().ok()
            .and_then(|p| p.parent().map(|d| d.join("tools/diarize.py")))
            .unwrap_or_else(|| PathBuf::from("tools/diarize.py")),
    ];
    for c in &candidates {
        if c.exists() { return Ok(c.clone()); }
    }
    Err(anyhow!("can't find tools/diarize.py — set REFRAME_DIARIZE_SCRIPT \
                 or run from packages/gamut/crates/vsl/"))
}

fn python_binary() -> String {
    std::env::var("REFRAME_PYTHON").unwrap_or_else(|_| "python3".into())
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GroqResponse {
    #[serde(default)] segments: Vec<GroqSegment>,
    #[serde(default)] words:    Vec<GroqWord>,
}

#[derive(Deserialize)]
struct GroqSegment {
    start: f32, end: f32, text: String,
}

#[derive(Deserialize)]
struct GroqWord {
    word:  String,
    start: f32,
    end:   f32,
}

#[derive(Default, Clone, Debug)]
struct DiarTurn {
    start_ms:   u64,
    end_ms:     u64,
    speaker_id: String,
}

// ---------------------------------------------------------------------------
// Joiner — pair whisper segments with diarization speakers
// ---------------------------------------------------------------------------

fn join_transcript_with_diarization(
    transcript: &GroqResponse,
    diar:       &[DiarTurn],
) -> Vec<AudioSegment> {
    transcript.segments.iter().map(|seg| {
        let start_ms = (seg.start * 1000.0) as u64;
        let end_ms   = (seg.end   * 1000.0) as u64;
        let speaker_id = best_overlap_speaker(start_ms, end_ms, diar)
            .unwrap_or_else(|| "speaker_0".into());

        // Words that fall inside this segment.
        let words: Vec<AudioWord> = transcript.words.iter()
            .filter(|w| {
                let ws = (w.start * 1000.0) as u64;
                ws >= start_ms && ws < end_ms
            })
            .map(|w| AudioWord {
                text:     w.word.clone(),
                start_ms: (w.start * 1000.0) as u64,
                end_ms:   (w.end   * 1000.0) as u64,
            })
            .collect();

        AudioSegment {
            start_ms,
            end_ms,
            speaker_id,
            text:             Some(seg.text.trim().into()),
            words:            if words.is_empty() { None } else { Some(words) },
            lip_sync_face_id: None,
            lip_sync_conf:    None,
        }
    }).collect()
}

fn best_overlap_speaker(start: u64, end: u64, diar: &[DiarTurn]) -> Option<String> {
    diar.iter()
        .map(|t| {
            let lo = start.max(t.start_ms);
            let hi = end.min(t.end_ms);
            let overlap = hi.saturating_sub(lo);
            (overlap, &t.speaker_id)
        })
        .filter(|(o, _)| *o > 0)
        .max_by_key(|(o, _)| *o)
        .map(|(_, s)| s.clone())
}

// ---------------------------------------------------------------------------

fn derive_clip_id(path: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(path.as_bytes());
    hex::encode(h.finalize())
}

fn uuid_short() -> String {
    use sha2::{Digest, Sha256};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let mut h = Sha256::new();
    h.update(now.to_le_bytes());
    hex::encode(&h.finalize()[..6])
}
