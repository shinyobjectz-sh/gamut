//! Python-sidecar analysis stages — OCR (PaddleOCR) and SAM3 (Meta).
//!
//! Both follow the same shape: spawn `python tools/<stage>.py <video> <every_ms>`,
//! read JSONL on stdout (one record per sampled frame), and merge into
//! the existing FrameIndex rows by timestamp.
//!
//! Why JSONL not a long-lived sidecar: per-clip startup is dominated by
//! the model load (≈ 1–3 s for OCR, 5–15 s for SAM3), but those models
//! are then reused for every sampled frame within the same process. So
//! one process per clip is cheap enough; a daemon would just complicate
//! the operational story.

use crate::types::{Bbox, FrameIndex, TextRegion};
use anyhow::{anyhow, Result};
use serde::Deserialize;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::io::{BufRead, BufReader};

// ---------------------------------------------------------------------------
// JSON wire types — match what the Python scripts emit on stdout.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct OcrLine {
    #[serde(rename = "frameIdx")]    frame_idx: u32,
    #[serde(rename = "timestampMs")] timestamp_ms: u64,
    regions: Vec<OcrRegion>,
}

#[derive(Deserialize)]
struct OcrRegion {
    text:       String,
    bbox:       Bbox,
    confidence: f32,
    #[serde(rename = "isOverlay", default)] is_overlay: bool,
}

#[derive(Deserialize)]
struct Sam3Line {
    #[serde(rename = "frameIdx")]    frame_idx: u32,
    #[serde(rename = "timestampMs")] timestamp_ms: u64,
    masks: Vec<Sam3Mask>,
}

#[derive(Deserialize, Clone, Debug, serde::Serialize)]
pub struct Sam3Mask {
    pub label:      String,
    pub bbox:       Bbox,
    pub polygon:    Vec<f32>,
    pub confidence: f32,
}

// ---------------------------------------------------------------------------
// Public API — run a stage and overlay its results onto an existing
// FrameIndex list. Each per-line timestamp is matched to the closest
// FrameIndex by timestamp.
// ---------------------------------------------------------------------------

pub fn run_ocr(
    video_path:   &str,
    every_ms:     u64,
    frames:       &mut [FrameIndex],
    python:       &str,
) -> Result<()> {
    let script = locate_script("ocr.py")?;
    let mut child = Command::new(python)
        .arg(&script)
        .arg(video_path)
        .arg(every_ms.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("spawn {python} ocr.py: {e}"))?;

    let stdout = child.stdout.take()
        .ok_or_else(|| anyhow!("ocr.py: no stdout"))?;
    let reader = BufReader::new(stdout);

    for line in reader.lines() {
        let line = line.map_err(|e| anyhow!("ocr.py read: {e}"))?;
        if line.is_empty() { continue; }
        let parsed: OcrLine = match serde_json::from_str(&line) {
            Ok(v)  => v,
            Err(e) => { tracing::debug!("ocr line skip: {e} · {line}"); continue; }
        };
        if let Some(f) = closest_frame(frames, parsed.timestamp_ms) {
            f.text_regions = parsed.regions.into_iter().map(|r| TextRegion {
                text:       r.text,
                bbox:       r.bbox,
                confidence: r.confidence,
                is_overlay: Some(r.is_overlay),
            }).collect();
        }
        // else: orphan OCR sample — no nearby frame to attach to. Drop.
        let _ = parsed.frame_idx;
    }

    let status = child.wait()?;
    if !status.success() {
        let mut err = String::new();
        if let Some(mut s) = child.stderr.take() {
            use std::io::Read;
            let _ = s.read_to_string(&mut err);
        }
        return Err(anyhow!("ocr.py exited {status}: {err}"));
    }
    Ok(())
}

pub fn run_sam3(
    video_path:   &str,
    every_ms:     u64,
    frames:       &mut [FrameIndex],
    python:       &str,
) -> Result<()> {
    let script = locate_script("sam3.py")?;
    let mut child = Command::new(python)
        .arg(&script)
        .arg(video_path)
        .arg(every_ms.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("spawn {python} sam3.py: {e}"))?;

    let stdout = child.stdout.take()
        .ok_or_else(|| anyhow!("sam3.py: no stdout"))?;
    let reader = BufReader::new(stdout);

    for line in reader.lines() {
        let line = line.map_err(|e| anyhow!("sam3.py read: {e}"))?;
        if line.is_empty() { continue; }
        let parsed: Sam3Line = match serde_json::from_str(&line) {
            Ok(v)  => v,
            Err(e) => { tracing::debug!("sam3 line skip: {e} · {line}"); continue; }
        };
        if let Some(f) = closest_frame(frames, parsed.timestamp_ms) {
            f.masks = Some(parsed.masks);
        }
        let _ = parsed.frame_idx;
    }

    let status = child.wait()?;
    if !status.success() {
        let mut err = String::new();
        if let Some(mut s) = child.stderr.take() {
            use std::io::Read;
            let _ = s.read_to_string(&mut err);
        }
        // Non-fatal — SAM3 might be gated/missing locally; we degrade to
        // an analysis without segmentation rather than failing the job.
        tracing::warn!("sam3.py exited {status} (continuing without masks): {err}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------

fn closest_frame(frames: &mut [FrameIndex], ts_ms: u64) -> Option<&mut FrameIndex> {
    if frames.is_empty() { return None; }
    let mut best_i = 0usize;
    let mut best_gap = u64::MAX;
    for (i, f) in frames.iter().enumerate() {
        let gap = (f.timestamp_ms as i64 - ts_ms as i64).unsigned_abs();
        if gap < best_gap { best_gap = gap; best_i = i; }
    }
    // Don't snap if the nearest sampled frame is more than half a sample
    // interval away — that means the stages disagreed about cadence and
    // the data isn't reliably matched. Accept generous slack: 500 ms.
    if best_gap > 500 { return None; }
    Some(&mut frames[best_i])
}

fn locate_script(name: &str) -> Result<PathBuf> {
    if let Ok(env) = std::env::var(format!("REFRAME_{}_SCRIPT",
            name.trim_end_matches(".py").to_uppercase())) {
        let p = PathBuf::from(env);
        if p.exists() { return Ok(p); }
    }
    let candidates = [
        PathBuf::from(format!("tools/{name}")),
        PathBuf::from(format!("packages/gamut/crates/vsl/tools/{name}")),
        std::env::current_exe().ok()
            .and_then(|p| p.parent().map(|d| d.join(format!("tools/{name}"))))
            .unwrap_or_else(|| PathBuf::from(format!("tools/{name}"))),
    ];
    for c in &candidates {
        if c.exists() { return Ok(c.clone()); }
    }
    Err(anyhow!("can't find tools/{name}"))
}
