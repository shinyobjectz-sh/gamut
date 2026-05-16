use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoReviewRequest {
    pub artifact: PathBuf,
    pub metadata_paths: Vec<PathBuf>,
    pub questions: Vec<String>,
    pub profile: ReviewProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoReviewReport {
    pub artifact: String,
    pub metadata_files: Vec<String>,
    pub profile: ReviewProfile,
    pub backend: String,
    pub raw: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewProfile {
    General,
    RenderSmoke,
    Creative,
    StockAgent,
}

impl ReviewProfile {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "general" => Ok(Self::General),
            "render-smoke" => Ok(Self::RenderSmoke),
            "creative" => Ok(Self::Creative),
            "stock-agent" => Ok(Self::StockAgent),
            other => anyhow::bail!(
                "unknown review profile {other:?}; expected general, render-smoke, creative, or stock-agent"
            ),
        }
    }

    fn guidance(self) -> &'static str {
        match self {
            Self::General => {
                "Use balanced judgment. Technical correctness, brief match, and visible defects are all relevant."
            }
            Self::RenderSmoke => {
                "This is a technical render-smoke artifact. Test-oriented copy or abstract graphics are acceptable. Focus on media duration, visible frame changes, legibility, aspect ratio, missing/blank layers, and metadata consistency."
            }
            Self::Creative => {
                "This is intended to be a creative output. Treat generic proof copy, boilerplate design, repeated template structure, weak visual hierarchy, or mismatch with the brief as actionable issues."
            }
            Self::StockAgent => {
                "This is intended to prove stock-footage authoring. Check that visible media plausibly matches imported stock metadata, that clips are not repeated without intent, and that the edit is more than a static poster with overlaid template text."
            }
        }
    }
}

pub fn default_questions() -> Vec<String> {
    [
        "Does the video contain visible motion or footage changes rather than a static placeholder?",
        "Does the video appear to reuse obvious stock/test/template footage, repeated clips, or boilerplate composition concepts?",
        "Are there visible text overlaps, clipped text, unreadable text, or unsafe-area violations?",
        "Does the rendered visual content match the provided metadata, brief, timeline, or CW XML context?",
        "Are time changes, shot changes, animations, and transitions plausible for the stated duration and frame count?",
        "Are there render defects such as black frames, stretched aspect ratios, frozen footage, missing media, poster-only output, or blank overlays?",
        "Do colors, typography, layout, and visual hierarchy look intentionally designed rather than default or cookie-cutter?",
        "What are the most important objective failures a developer should fix before accepting this eval?",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

pub fn build_prompt(
    metadata: &[(PathBuf, String)],
    questions: &[String],
    profile: ReviewProfile,
) -> String {
    let mut prompt = String::from(
        "You are reviewing a rendered Colorwave/CW XML video artifact for developer eval evidence.\n\
         Be objective and concrete. Do not infer success from the fact that a file exists.\n\
         Inspect the actual video frames over time and compare them to any attached metadata.\n\
         Return strict JSON only.\n\n\
         Required JSON shape:\n\
         {\n\
           \"pass\": boolean,\n\
           \"confidence\": number,\n\
           \"summary\": string,\n\
           \"answers\": [{\"question\": string, \"answer\": string, \"evidence\": string, \"severity\": \"pass\"|\"info\"|\"warning\"|\"fail\"}],\n\
           \"findings\": [{\"id\": string, \"severity\": \"info\"|\"warning\"|\"fail\", \"timecode\": string|null, \"expected\": string, \"observed\": string, \"evidence\": string, \"suggested_fix\": string}],\n\
           \"detected_media\": {\"has_visible_video\": boolean, \"appears_static\": boolean, \"suspected_reused_or_template_assets\": boolean, \"notes\": string},\n\
           \"timeline\": {\"duration_matches_metadata\": boolean|null, \"shot_changes_visible\": boolean|null, \"animation_changes_visible\": boolean|null, \"notes\": string},\n\
           \"layout\": {\"text_readable\": boolean|null, \"text_clipped_or_overlapped\": boolean|null, \"aspect_ratio_ok\": boolean|null, \"notes\": string},\n\
           \"fixes\": [string]\n\
         }\n\n",
    );

    prompt.push_str(&format!(
        "Evaluation profile: {:?}\nProfile guidance: {}\n\n",
        profile,
        profile.guidance()
    ));

    prompt.push_str("Questions to answer:\n");
    for (idx, question) in questions.iter().enumerate() {
        prompt.push_str(&format!("{}. {}\n", idx + 1, question));
    }

    if !metadata.is_empty() {
        prompt.push_str("\nMetadata/context files:\n");
        for (path, body) in metadata {
            prompt.push_str(&format!(
                "\n--- {} ---\n{}\n--- end {} ---\n",
                path.display(),
                truncate_chars(body, 32_000),
                path.display(),
            ));
        }
    }

    prompt
}

pub fn review(req: VideoReviewRequest) -> Result<VideoReviewReport> {
    if !req.artifact.exists() {
        anyhow::bail!("artifact not found: {}", req.artifact.display());
    }
    let mut metadata = Vec::new();
    for path in &req.metadata_paths {
        let body =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        metadata.push((path.clone(), body));
    }
    let questions = if req.questions.is_empty() {
        default_questions()
    } else {
        req.questions
    };
    let prompt = build_prompt(&metadata, &questions, req.profile);
    let raw = crate::gemini::review_artifact_json(&req.artifact, &prompt)?;
    let backend = raw
        .get("_backend")
        .and_then(|v| v.as_str())
        .unwrap_or("gemini")
        .to_string();
    Ok(VideoReviewReport {
        artifact: req.artifact.display().to_string(),
        metadata_files: req
            .metadata_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        profile: req.profile,
        backend,
        raw,
    })
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars).collect();
    out.push_str("\n...[truncated]...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn prompt_includes_objective_video_checks() {
        let prompt = build_prompt(
            &[(
                Path::new("report.json").to_path_buf(),
                "{\"duration_frames\":90}".into(),
            )],
            &default_questions(),
            ReviewProfile::Creative,
        );
        assert!(prompt.contains("Do not infer success from the fact that a file exists"));
        assert!(prompt.contains("repeated clips"));
        assert!(prompt.contains("text overlaps"));
        assert!(prompt.contains("duration_frames"));
        assert!(prompt.contains("\"fixes\""));
        assert!(prompt.contains("\"findings\""));
        assert!(prompt.contains("Creative"));
    }
}
