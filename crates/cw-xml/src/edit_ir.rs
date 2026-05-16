use std::collections::BTreeMap;

use serde::Serialize;

use crate::ir::*;
use crate::time::{parse_time, Fps};
use crate::{validate, CwXmlError};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CompilePackage {
    pub edit_ir: EditIr,
    pub render_plan: RenderPlan,
    pub ffmpeg_plan: FfmpegPlan,
    pub hyperframes_plan: HyperFramesPlan,
    pub checks: CompileChecks,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EditIr {
    pub project: ProjectIr,
    pub assets: Vec<AssetIr>,
    pub analysis: Vec<AnalysisIr>,
    pub exports: Vec<ExportIr>,
    pub sequences: Vec<SequenceIr>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProjectIr {
    pub fps: u32,
    pub resolution: String,
    pub aspect: String,
    pub duration_frames: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AssetIr {
    pub id: String,
    pub kind: String,
    pub src: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AnalysisIr {
    pub id: String,
    pub kind: String,
    pub asset: Option<String>,
    pub src: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ExportIr {
    pub id: String,
    pub aspect: String,
    pub backend: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SequenceIr {
    pub id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub scenes: Vec<SceneIr>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SceneIr {
    pub id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub shots: Vec<ShotIr>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ShotIr {
    pub id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub composition: Option<String>,
    pub clips: Vec<ClipIr>,
    pub layers: Vec<LayerIr>,
    pub captions: Vec<CaptionIr>,
    pub constraints: Vec<ConstraintIr>,
    pub animations: Vec<AnimationIr>,
    pub transitions: Vec<TransitionIr>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ClipIr {
    pub id: String,
    pub asset: String,
    pub source_in_frame: u32,
    pub source_out_frame: u32,
    pub timeline_start_frame: u32,
    pub timeline_end_frame: u32,
    pub sync: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LayerIr {
    pub id: String,
    pub kind: String,
    pub role: Option<String>,
    pub anchor: Option<String>,
    pub safe: Option<String>,
    pub src: Option<String>,
    pub timeline_start_frame: u32,
    pub timeline_end_frame: u32,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CaptionIr {
    pub id: String,
    pub source: String,
    pub mode: Option<String>,
    pub anchor: Option<String>,
    pub safe: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ConstraintIr {
    pub id: String,
    pub kind: String,
    pub target: Option<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AnimationIr {
    pub id: String,
    pub subject: String,
    pub intent: String,
    pub direction: Option<String>,
    pub principle: Option<String>,
    pub start_frame: u32,
    pub end_frame: u32,
    pub easing: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TransitionIr {
    pub phase: String,
    pub kind: String,
    pub start_frame: u32,
    pub end_frame: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RenderPlan {
    pub duration_frames: u32,
    pub exports: Vec<ExportIr>,
    pub backends: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FfmpegPlan {
    pub operations: Vec<FfmpegOperation>,
    pub script: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FfmpegOperation {
    pub op: String,
    pub asset: String,
    pub src: String,
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HyperFramesPlan {
    pub composition_id: String,
    pub duration_seconds: f64,
    pub html: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CompileChecks {
    pub validation_errors: usize,
    pub validation_warnings: usize,
    pub asset_count: usize,
    pub analysis_count: usize,
    pub clip_count: usize,
    pub hyperframes_enabled: bool,
    pub ffmpeg_enabled: bool,
}

pub type ColorwaveTimeline = EditIr;

pub fn compile_timeline(doc: &CwXmlDocument) -> Result<ColorwaveTimeline, CwXmlError> {
    let report = validate(doc);
    if report.has_errors() {
        return Err(CwXmlError::ValidationFailed(report.error_count()));
    }
    let fps = doc.fps.expect("validated document has fps");
    build_edit_ir(doc, fps)
}

pub fn compile_document(doc: &CwXmlDocument) -> Result<CompilePackage, CwXmlError> {
    let report = validate(doc);
    if report.has_errors() {
        return Err(CwXmlError::ValidationFailed(report.error_count()));
    }
    let fps = doc.fps.expect("validated document has fps");
    let edit_ir = compile_timeline(doc)?;
    let exports = if edit_ir.exports.is_empty() {
        vec![ExportIr {
            id: "default".to_string(),
            aspect: edit_ir.project.aspect.clone(),
            backend: "hybrid".to_string(),
        }]
    } else {
        edit_ir.exports.clone()
    };
    let backends = backends_for_exports(&exports);
    let ffmpeg_enabled = backends.iter().any(|backend| backend == "ffmpeg");
    let hyperframes_enabled = backends.iter().any(|backend| backend == "hyperframes");
    let ffmpeg_plan = build_ffmpeg_plan(&edit_ir, fps, ffmpeg_enabled);
    let hyperframes_plan = build_hyperframes_plan(&edit_ir, fps, hyperframes_enabled);
    let checks = CompileChecks {
        validation_errors: 0,
        validation_warnings: report.warning_count(),
        asset_count: edit_ir.assets.len(),
        analysis_count: edit_ir.analysis.len(),
        clip_count: edit_ir
            .sequences
            .iter()
            .flat_map(|sequence| &sequence.scenes)
            .flat_map(|scene| &scene.shots)
            .map(|shot| shot.clips.len())
            .sum(),
        hyperframes_enabled,
        ffmpeg_enabled,
    };

    Ok(CompilePackage {
        render_plan: RenderPlan {
            duration_frames: edit_ir.project.duration_frames,
            exports,
            backends,
        },
        edit_ir,
        ffmpeg_plan,
        hyperframes_plan,
        checks,
    })
}

fn build_edit_ir(doc: &CwXmlDocument, fps: Fps) -> Result<EditIr, CwXmlError> {
    let resolution = doc
        .resolution
        .clone()
        .expect("validated document has resolution");
    let mut sequence_cursor = 0;
    let mut sequences = Vec::new();
    for sequence in &doc.sequences {
        let sequence_start = sequence_cursor;
        let sequence_duration = frames(sequence.duration.as_ref(), fps)?;
        let mut scene_cursor = sequence_start;
        let mut scenes = Vec::new();
        for scene in &sequence.scenes {
            let scene_start = scene_cursor;
            let scene_duration = frames(scene.duration.as_ref(), fps)?;
            let mut shot_cursor = scene_start;
            let mut shots = Vec::new();
            for shot in &scene.shots {
                let shot_start = shot_cursor;
                let shot_duration = frames(shot.duration.as_ref(), fps)?;
                let shot_end = shot_start + shot_duration;
                shots.push(build_shot_ir(shot, fps, shot_start, shot_end)?);
                shot_cursor = shot_end;
            }
            let scene_end = scene_start + scene_duration;
            scenes.push(SceneIr {
                id: scene.id.clone(),
                start_frame: scene_start,
                end_frame: scene_end,
                shots,
            });
            scene_cursor = scene_end;
        }
        let sequence_end = sequence_start + sequence_duration;
        sequences.push(SequenceIr {
            id: sequence.id.clone(),
            start_frame: sequence_start,
            end_frame: sequence_end,
            scenes,
        });
        sequence_cursor = sequence_end;
    }

    Ok(EditIr {
        project: ProjectIr {
            fps: fps.0,
            resolution: format!("{}x{}", resolution.width, resolution.height),
            aspect: doc.aspect.clone().expect("validated document has aspect"),
            duration_frames: sequence_cursor,
        },
        assets: doc
            .assets
            .iter()
            .map(|asset| AssetIr {
                id: asset.id.clone(),
                kind: asset.kind.clone(),
                src: asset.src.clone(),
            })
            .collect(),
        analysis: doc
            .analysis
            .iter()
            .map(|analysis| AnalysisIr {
                id: analysis.id.clone(),
                kind: analysis.kind.clone(),
                asset: analysis.asset.clone(),
                src: analysis.src.clone(),
            })
            .collect(),
        exports: doc
            .exports
            .iter()
            .map(|export| ExportIr {
                id: export.id.clone(),
                aspect: export.aspect.clone(),
                backend: export.backend.clone(),
            })
            .collect(),
        sequences,
    })
}

fn build_shot_ir(
    shot: &Shot,
    fps: Fps,
    shot_start: u32,
    shot_end: u32,
) -> Result<ShotIr, CwXmlError> {
    Ok(ShotIr {
        id: shot.id.clone(),
        start_frame: shot_start,
        end_frame: shot_end,
        composition: shot.composition.clone(),
        clips: shot
            .clips
            .iter()
            .map(|clip| {
                let source_in_frame = optional_frames(clip.in_time.as_ref(), fps)?.unwrap_or(0);
                let source_out_frame = optional_frames(clip.out_time.as_ref(), fps)?
                    .unwrap_or(source_in_frame + (shot_end - shot_start));
                let timeline_start_offset = optional_frames(clip.start.as_ref(), fps)?.unwrap_or(0);
                let clip_duration = optional_frames(clip.duration.as_ref(), fps)?
                    .unwrap_or(source_out_frame - source_in_frame);
                let timeline_start_frame = shot_start + timeline_start_offset;
                Ok(ClipIr {
                    id: clip.id.clone(),
                    asset: clip.asset.clone(),
                    source_in_frame,
                    source_out_frame,
                    timeline_start_frame,
                    timeline_end_frame: timeline_start_frame + clip_duration,
                    sync: clip.sync.clone(),
                })
            })
            .collect::<Result<Vec<_>, CwXmlError>>()?,
        layers: shot
            .layers
            .iter()
            .map(|layer| {
                let timeline_start_offset = optional_frames(layer.start.as_ref(), fps)?.unwrap_or(0);
                let layer_duration =
                    optional_frames(layer.duration.as_ref(), fps)?.unwrap_or(shot_end - shot_start);
                let timeline_start_frame = shot_start + timeline_start_offset;
                Ok(LayerIr {
                    id: layer.id.clone(),
                    kind: layer.kind.clone(),
                    role: layer.role.clone(),
                    anchor: layer.anchor.clone(),
                    safe: layer.safe.clone(),
                    src: layer.src.clone(),
                    timeline_start_frame,
                    timeline_end_frame: timeline_start_frame + layer_duration,
                    text: layer.text.clone(),
                })
            })
            .collect::<Result<Vec<_>, CwXmlError>>()?,
        captions: shot
            .captions
            .iter()
            .map(|caption| CaptionIr {
                id: caption.id.clone(),
                source: caption.source.clone(),
                mode: caption.mode.clone(),
                anchor: caption.anchor.clone(),
                safe: caption.safe.clone(),
            })
            .collect(),
        constraints: shot
            .constraints
            .iter()
            .map(|constraint| ConstraintIr {
                id: constraint.id.clone(),
                kind: constraint.kind.clone(),
                target: constraint.target.clone(),
                value: constraint.value.clone(),
            })
            .collect(),
        animations: shot
            .animations
            .iter()
            .map(|animation| {
                let start = optional_frames(animation.start.as_ref(), fps)?.unwrap_or(0);
                let duration = frames(animation.duration.as_ref(), fps)?;
                Ok(AnimationIr {
                    id: animation.id.clone(),
                    subject: animation.subject.clone(),
                    intent: animation.intent.clone(),
                    direction: animation.direction.clone(),
                    principle: animation.principle.clone(),
                    start_frame: shot_start + start,
                    end_frame: shot_start + start + duration,
                    easing: animation.easing.clone(),
                })
            })
            .collect::<Result<Vec<_>, CwXmlError>>()?,
        transitions: shot
            .transitions
            .iter()
            .map(|transition| {
                let duration = frames(transition.duration.as_ref(), fps)?;
                let (start_frame, end_frame) = match transition.phase {
                    TransitionPhase::In => (shot_start, shot_start + duration),
                    TransitionPhase::Out => (shot_end - duration, shot_end),
                };
                Ok(TransitionIr {
                    phase: match transition.phase {
                        TransitionPhase::In => "in".to_string(),
                        TransitionPhase::Out => "out".to_string(),
                    },
                    kind: transition.kind.clone(),
                    start_frame,
                    end_frame,
                })
            })
            .collect::<Result<Vec<_>, CwXmlError>>()?,
    })
}

fn build_ffmpeg_plan(edit_ir: &EditIr, fps: Fps, enabled: bool) -> FfmpegPlan {
    if !enabled {
        return FfmpegPlan {
            operations: Vec::new(),
            script: "#!/usr/bin/env bash\nset -euo pipefail\n# ffmpeg backend disabled for this export.\n".to_string(),
        };
    }

    let assets: BTreeMap<_, _> = edit_ir
        .assets
        .iter()
        .map(|asset| (asset.id.as_str(), asset))
        .collect();
    let mut operations = Vec::new();
    for shot in edit_ir
        .sequences
        .iter()
        .flat_map(|sequence| &sequence.scenes)
        .flat_map(|scene| &scene.shots)
    {
        for clip in &shot.clips {
            let Some(asset) = assets.get(clip.asset.as_str()) else {
                continue;
            };
            if asset.kind != "video" && asset.kind != "audio" {
                continue;
            }
            operations.push(FfmpegOperation {
                op: "trim".to_string(),
                asset: clip.asset.clone(),
                src: asset.src.clone(),
                start_seconds: frame_seconds(clip.source_in_frame, fps),
                duration_seconds: frame_seconds(clip.source_out_frame - clip.source_in_frame, fps),
                output: format!("clips/{}-{}.mp4", shot.id, clip.id),
            });
        }
    }
    let script = ffmpeg_script(&operations);
    FfmpegPlan { operations, script }
}

fn build_hyperframes_plan(edit_ir: &EditIr, fps: Fps, enabled: bool) -> HyperFramesPlan {
    let duration_seconds = frame_seconds(edit_ir.project.duration_frames, fps);
    let html = if enabled {
        hyperframes_html(edit_ir, duration_seconds)
    } else {
        "<!-- HyperFrames backend disabled for this export. -->\n".to_string()
    };
    HyperFramesPlan {
        composition_id: "cw-xml-main".to_string(),
        duration_seconds,
        html,
    }
}

fn backends_for_exports(exports: &[ExportIr]) -> Vec<String> {
    let mut backends = Vec::new();
    for export in exports {
        match export.backend.as_str() {
            "hybrid" => {
                push_unique(&mut backends, "ffmpeg");
                push_unique(&mut backends, "hyperframes");
            }
            "ffmpeg" => push_unique(&mut backends, "ffmpeg"),
            "hyperframes" => push_unique(&mut backends, "hyperframes"),
            _ => {}
        }
    }
    backends
}

fn push_unique(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|existing| existing == value) {
        values.push(value.to_string());
    }
}

fn ffmpeg_script(operations: &[FfmpegOperation]) -> String {
    let mut script =
        String::from("#!/usr/bin/env bash\nset -euo pipefail\nmkdir -p clips output\n");
    for operation in operations {
        script.push_str(&format!(
            "ffmpeg -y -ss {:.3} -i {:?} -t {:.3} -c copy {:?}\n",
            operation.start_seconds, operation.src, operation.duration_seconds, operation.output
        ));
    }
    if operations.is_empty() {
        script.push_str("# No source-footage trim operations were generated.\n");
    } else {
        script.push_str("cat > output/concat.txt <<'EOF'\n");
        for operation in operations {
            script.push_str(&format!("file '../{}'\n", operation.output));
        }
        script.push_str(
            "EOF\nffmpeg -y -f concat -safe 0 -i output/concat.txt -c copy output/render.mp4\n",
        );
    }
    script
}

fn hyperframes_html(edit_ir: &EditIr, duration_seconds: f64) -> String {
    let mut html = format!(
        r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>CW XML</title>
  <style>
    body {{ margin: 0; background: #111; color: #f7f3ea; font-family: Inter, system-ui, sans-serif; }}
    [data-composition-id="cw-xml-main"] {{ position: relative; width: 100vw; height: 100vh; overflow: hidden; }}
    .cw-shot {{ position: absolute; inset: 0; display: grid; place-items: center; opacity: 0; }}
    .cw-layer {{ max-width: 70%; text-align: center; font-size: 72px; line-height: 1.05; }}
  </style>
</head>
<body>
  <div data-composition-id="cw-xml-main" data-start="0" data-duration="{duration_seconds:.3}" data-width="1920" data-height="1080">
"#
    );
    for shot in edit_ir
        .sequences
        .iter()
        .flat_map(|sequence| &sequence.scenes)
        .flat_map(|scene| &scene.shots)
    {
        html.push_str(&format!(
            "    <section id=\"{}\" class=\"cw-shot\" data-start=\"{:.3}\" data-duration=\"{:.3}\">\n",
            shot.id,
            frame_seconds(shot.start_frame, Fps(edit_ir.project.fps)),
            frame_seconds(shot.end_frame - shot.start_frame, Fps(edit_ir.project.fps))
        ));
        for layer in &shot.layers {
            let text = layer
                .text
                .as_deref()
                .unwrap_or(layer.role.as_deref().unwrap_or(&layer.id));
            html.push_str(&format!(
                "      <div id=\"{}\" class=\"cw-layer\" data-kind=\"{}\">{}</div>\n",
                layer.id,
                layer.kind,
                escape_html(text)
            ));
        }
        html.push_str("    </section>\n");
    }
    html.push_str(
        r#"  </div>
  <script src="https://cdn.jsdelivr.net/npm/gsap@3.14.2/dist/gsap.min.js"></script>
  <script>
    window.__timelines = window.__timelines || {};
    const tl = gsap.timeline({ paused: true });
"#,
    );
    for shot in edit_ir
        .sequences
        .iter()
        .flat_map(|sequence| &sequence.scenes)
        .flat_map(|scene| &scene.shots)
    {
        html.push_str(&format!(
            "    tl.to(\"#{}\", {{ opacity: 1, duration: 0.001 }}, {:.3});\n",
            shot.id,
            frame_seconds(shot.start_frame, Fps(edit_ir.project.fps))
        ));
        html.push_str(&format!(
            "    tl.to(\"#{}\", {{ opacity: 0, duration: 0.001 }}, {:.3});\n",
            shot.id,
            frame_seconds(shot.end_frame, Fps(edit_ir.project.fps))
        ));
    }
    html.push_str(
        r#"    window.__timelines["cw-xml-main"] = tl;
  </script>
</body>
</html>
"#,
    );
    html
}

fn frames(value: Option<&String>, fps: Fps) -> Result<u32, CwXmlError> {
    let Some(value) = value else {
        return Err(CwXmlError::Compile(
            "missing required time value".to_string(),
        ));
    };
    Ok(parse_time(value, fps)?.0)
}

fn optional_frames(value: Option<&String>, fps: Fps) -> Result<Option<u32>, CwXmlError> {
    value
        .map(|value| parse_time(value, fps).map(|time| time.0))
        .transpose()
}

fn frame_seconds(frames: u32, fps: Fps) -> f64 {
    frames as f64 / fps.0 as f64
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
