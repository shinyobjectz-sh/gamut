//! Convex HTTP client for the worker.
//!
//! All worker→Convex traffic goes through these three endpoints, all
//! shared-secret authed (mirror of `videoReframeHttp.ts`):
//!
//!   POST /reframe/progress  — status / progress / confidence ping
//!   POST /reframe/frames    — bulk FrameIndex insert
//!   POST /reframe/audio     — AudioIndex upsert
//!
//! Failures are logged and swallowed — losing a progress ping is not
//! worth aborting an extraction job over. Frame writes do retry once
//! since the data is the actual product.

use crate::{timings::Timings, types::{AudioSegment, FrameIndex}, Config};
use anyhow::Result;
use serde::Serialize;
use serde_json::json;
use std::time::Duration;

pub struct ConvexClient {
    site_url: String,
    secret:   String,
    http:     reqwest::Client,
}

/// Clip metadata sent on first progress ping. The Convex side patches it
/// in only when the corresponding row field is empty so the editor's
/// authoritative `registerClip` values win when both run.
pub struct ClipMeta {
    pub source_path: String,
    pub width:       u32,
    pub height:      u32,
    pub fps:         f32,
    pub duration_ms: u64,
}

#[derive(Serialize)]
struct FrameWriteBody<'a> {
    #[serde(rename = "clipId")] clip_id: &'a str,
    frames: &'a [FrameIndex],
}

#[derive(Serialize)]
struct AudioWriteBody<'a> {
    #[serde(rename = "clipId")]         clip_id:         &'a str,
    segments:                            &'a [AudioSegment],
    #[serde(rename = "diarConfidence")] diar_confidence: f32,
}

impl ConvexClient {
    pub fn new(cfg: &Config) -> Result<Self> {
        Ok(Self {
            site_url: cfg.convex_site_url.trim_end_matches('/').to_string(),
            secret:   cfg.worker_secret.clone(),
            http:     reqwest::Client::builder()
                        .timeout(Duration::from_secs(30))
                        .build()?,
        })
    }

    /// Update progress + (optionally) status / confidence / error / metadata / timings.
    /// Best-effort — logs and swallows errors. Metadata is only sent on
    /// the first call so downstream patches don't clobber editor-side
    /// authoritative values.
    pub async fn progress(
        &self,
        clip_id:    &str,
        progress:   f32,
        status:     Option<&str>,
        confidence: Option<f32>,
        error:      Option<&str>,
        meta:       Option<&ClipMeta>,
        timings:    Option<&Timings>,
    ) {
        let mut body = json!({
            "clipId":   clip_id,
            "progress": progress,
        });
        if let Some(s) = status     { body["status"]     = json!(s); }
        if let Some(c) = confidence { body["confidence"] = json!(c); }
        if let Some(e) = error      { body["error"]      = json!(e); }
        if let Some(m) = meta {
            body["sourcePath"] = json!(m.source_path);
            body["width"]      = json!(m.width);
            body["height"]     = json!(m.height);
            body["fps"]        = json!(m.fps);
            body["durationMs"] = json!(m.duration_ms);
        }
        if let Some(t) = timings {
            body["analysisTiming"] = serde_json::to_value(t).unwrap_or(json!({}));
        }

        if let Err(e) = self.post("/reframe/progress", &body).await {
            tracing::warn!("convex progress ping failed: {e:#}");
        }
    }

    /// Stream frames in batches. Convex has request-size limits; chunking
    /// avoids the "request too large" failure mode for long clips.
    pub async fn frames(&self, clip_id: &str, frames: &[FrameIndex]) -> Result<()> {
        const CHUNK: usize = 64;          // ~30s of clip @ 8 fps sample rate
        for batch in frames.chunks(CHUNK) {
            let body = FrameWriteBody { clip_id, frames: batch };
            let mut last_err: Option<anyhow::Error> = None;
            for attempt in 0..2 {
                match self.post("/reframe/frames", &body).await {
                    Ok(_)  => { last_err = None; break; }
                    Err(e) => {
                        tracing::warn!("frames POST attempt {attempt} failed: {e:#}");
                        last_err = Some(e);
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
            }
            if let Some(e) = last_err { return Err(e); }
        }
        Ok(())
    }

    pub async fn audio(
        &self,
        clip_id:         &str,
        segments:        &[AudioSegment],
        diar_confidence: f32,
    ) -> Result<()> {
        let body = AudioWriteBody { clip_id, segments, diar_confidence };
        self.post("/reframe/audio", &body).await
    }

    pub async fn audio_signals(
        &self,
        clip_id: &str,
        signals: &crate::audio_signals::AudioSignals,
    ) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            clip_id: &'a str,
            signals: &'a crate::audio_signals::AudioSignals,
        }
        let body = Body { clip_id, signals };
        self.post("/reframe/audio_signals", &body).await
    }

    pub async fn audio_classify(
        &self,
        clip_id: &str,
        labels:  &crate::audio_classify::AudioClipLabels,
    ) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            clip_id: &'a str,
            labels:  &'a crate::audio_classify::AudioClipLabels,
        }
        let body = Body { clip_id, labels };
        self.post("/reframe/audio_classify", &body).await
    }

    async fn post<T: Serialize>(&self, path: &str, body: &T) -> Result<()> {
        let url = format!("{}{}", self.site_url, path);
        let res = self.http
            .post(&url)
            .header("x-reframe-worker-secret", &self.secret)
            .json(body)
            .send().await?;
        let status = res.status();
        if !status.is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("convex {path} → {status}: {text}"));
        }
        Ok(())
    }
}
