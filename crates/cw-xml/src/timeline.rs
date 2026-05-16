use std::fmt::Write;

use crate::ir::*;
use crate::time::{parse_time, Fps, FrameTime};
use crate::{validate, CwXmlError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTimeline {
    pub fps: Fps,
    pub resolution: Resolution,
    pub aspect: String,
    pub duration: FrameTime,
    pub sequences: Vec<ResolvedSequence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSequence {
    pub id: String,
    pub start: FrameTime,
    pub end: FrameTime,
    pub scenes: Vec<ResolvedScene>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScene {
    pub id: String,
    pub start: FrameTime,
    pub end: FrameTime,
    pub shots: Vec<ResolvedShot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedShot {
    pub id: String,
    pub start: FrameTime,
    pub end: FrameTime,
    pub clips: Vec<ResolvedClip>,
    pub layers: Vec<ResolvedLayer>,
    pub captions: Vec<ResolvedCaption>,
    pub constraints: Vec<ResolvedConstraint>,
    pub animations: Vec<ResolvedAnimation>,
    pub transitions: Vec<ResolvedTransition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedClip {
    pub id: String,
    pub asset: String,
    pub source_in: FrameTime,
    pub source_out: FrameTime,
    pub start: FrameTime,
    pub end: FrameTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLayer {
    pub id: String,
    pub kind: String,
    pub role: Option<String>,
    pub anchor: Option<String>,
    pub safe: Option<String>,
    pub src: Option<String>,
    pub start: FrameTime,
    pub end: FrameTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCaption {
    pub id: String,
    pub source: String,
    pub mode: Option<String>,
    pub anchor: Option<String>,
    pub safe: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConstraint {
    pub id: String,
    pub kind: String,
    pub target: Option<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAnimation {
    pub id: String,
    pub intent: String,
    pub direction: Option<String>,
    pub principle: Option<String>,
    pub start: FrameTime,
    pub end: FrameTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTransition {
    pub phase: TransitionPhase,
    pub kind: String,
    pub start: FrameTime,
    pub end: FrameTime,
}

pub fn resolve_timeline(doc: &CwXmlDocument) -> Result<ResolvedTimeline, CwXmlError> {
    let report = validate(doc);
    if report.has_errors() {
        return Err(CwXmlError::ValidationFailed(report.error_count()));
    }

    let fps = doc.fps.expect("validation requires fps");
    let resolution = doc
        .resolution
        .clone()
        .expect("validation requires resolution");
    let aspect = doc.aspect.clone().expect("validation requires aspect");

    let mut cursor = FrameTime(0);
    let mut sequences = Vec::new();
    for sequence in &doc.sequences {
        let duration = required_frames(&sequence.duration, fps)?;
        let start = cursor;
        let end = FrameTime(start.0 + duration.0);
        sequences.push(resolve_sequence(sequence, fps, start)?);
        cursor = end;
    }

    Ok(ResolvedTimeline {
        fps,
        resolution,
        aspect,
        duration: cursor,
        sequences,
    })
}

impl ResolvedTimeline {
    pub fn format_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Project: cw-xml");
        let _ = writeln!(out, "FPS: {}", self.fps.0);
        let _ = writeln!(
            out,
            "Resolution: {}x{}",
            self.resolution.width, self.resolution.height
        );
        let _ = writeln!(out, "Aspect: {}", self.aspect);
        let _ = writeln!(
            out,
            "Duration: {}f / {:.3}s",
            self.duration.0,
            self.duration.seconds(self.fps)
        );
        let _ = writeln!(out);

        for sequence in &self.sequences {
            let _ = writeln!(
                out,
                "Sequence {} {}-{}",
                sequence.id,
                fmt_frame(sequence.start),
                fmt_frame(sequence.end)
            );
            for scene in &sequence.scenes {
                let _ = writeln!(
                    out,
                    "  Scene {} {}-{}",
                    scene.id,
                    fmt_frame(scene.start),
                    fmt_frame(scene.end)
                );
                for shot in &scene.shots {
                    let _ = writeln!(
                        out,
                        "    Shot {} {}-{}",
                        shot.id,
                        fmt_frame(shot.start),
                        fmt_frame(shot.end)
                    );
                    for clip in &shot.clips {
                        let _ = writeln!(
                            out,
                            "      Clip {} asset={} {}-{} source={}-{}",
                            clip.id,
                            clip.asset,
                            fmt_frame(clip.start),
                            fmt_frame(clip.end),
                            fmt_frame(clip.source_in),
                            fmt_frame(clip.source_out)
                        );
                    }
                    for layer in &shot.layers {
                        let role = layer.role.as_deref().unwrap_or("none");
                        let anchor = layer.anchor.as_deref().unwrap_or("none");
                        let safe = layer.safe.as_deref().unwrap_or("none");
                        if let Some(src) = layer.src.as_deref() {
                            let _ = writeln!(
                                out,
                                "      Layer {} {}/{} {}-{} anchor={} safe={} src={}",
                                layer.id,
                                layer.kind,
                                role,
                                fmt_frame(layer.start),
                                fmt_frame(layer.end),
                                anchor,
                                safe,
                                src
                            );
                        } else {
                            let _ = writeln!(
                                out,
                                "      Layer {} {}/{} anchor={} safe={}",
                                layer.id, layer.kind, role, anchor, safe
                            );
                        }
                    }
                    for caption in &shot.captions {
                        let mode = caption.mode.as_deref().unwrap_or("none");
                        let anchor = caption.anchor.as_deref().unwrap_or("none");
                        let safe = caption.safe.as_deref().unwrap_or("none");
                        let _ = writeln!(
                            out,
                            "      Caption {} source={} mode={} anchor={} safe={}",
                            caption.id, caption.source, mode, anchor, safe
                        );
                    }
                    for constraint in &shot.constraints {
                        let target = constraint.target.as_deref().unwrap_or("none");
                        let value = constraint.value.as_deref().unwrap_or("none");
                        let _ = writeln!(
                            out,
                            "      Constraint {} {} target={} value={}",
                            constraint.id, constraint.kind, target, value
                        );
                    }
                    for animation in &shot.animations {
                        let direction = animation.direction.as_deref().unwrap_or("none");
                        let principle = animation.principle.as_deref().unwrap_or("none");
                        let _ = writeln!(
                            out,
                            "      Animation {} {}/{} {}-{} principle={}",
                            animation.id,
                            animation.intent,
                            direction,
                            fmt_frame(animation.start),
                            fmt_frame(animation.end),
                            principle
                        );
                    }
                    for transition in &shot.transitions {
                        let phase = match transition.phase {
                            TransitionPhase::In => "in",
                            TransitionPhase::Out => "out",
                        };
                        let _ = writeln!(
                            out,
                            "      Transition {} {} {}-{}",
                            phase,
                            transition.kind,
                            fmt_frame(transition.start),
                            fmt_frame(transition.end)
                        );
                    }
                }
            }
        }
        out
    }
}

impl std::fmt::Display for ResolvedTimeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format_text())
    }
}

fn resolve_sequence(
    sequence: &Sequence,
    fps: Fps,
    sequence_start: FrameTime,
) -> Result<ResolvedSequence, CwXmlError> {
    let duration = required_frames(&sequence.duration, fps)?;
    let mut cursor = sequence_start;
    let mut scenes = Vec::new();
    for scene in &sequence.scenes {
        let resolved = resolve_scene(scene, fps, cursor)?;
        cursor = resolved.end;
        scenes.push(resolved);
    }
    Ok(ResolvedSequence {
        id: sequence.id.clone(),
        start: sequence_start,
        end: FrameTime(sequence_start.0 + duration.0),
        scenes,
    })
}

fn resolve_scene(
    scene: &Scene,
    fps: Fps,
    scene_start: FrameTime,
) -> Result<ResolvedScene, CwXmlError> {
    let duration = required_frames(&scene.duration, fps)?;
    let mut cursor = scene_start;
    let mut shots = Vec::new();
    for shot in &scene.shots {
        let resolved = resolve_shot(shot, fps, cursor)?;
        cursor = resolved.end;
        shots.push(resolved);
    }
    Ok(ResolvedScene {
        id: scene.id.clone(),
        start: scene_start,
        end: FrameTime(scene_start.0 + duration.0),
        shots,
    })
}

fn resolve_shot(shot: &Shot, fps: Fps, shot_start: FrameTime) -> Result<ResolvedShot, CwXmlError> {
    let duration = required_frames(&shot.duration, fps)?;
    let shot_end = FrameTime(shot_start.0 + duration.0);
    let mut clips = Vec::new();
    for clip in &shot.clips {
        let source_in = optional_frames(&clip.in_time, fps)?.unwrap_or(FrameTime(0));
        let source_out =
            optional_frames(&clip.out_time, fps)?.unwrap_or(FrameTime(source_in.0 + duration.0));
        let start_offset = optional_frames(&clip.start, fps)?.unwrap_or(FrameTime(0));
        let clip_duration =
            optional_frames(&clip.duration, fps)?.unwrap_or(FrameTime(source_out.0 - source_in.0));
        clips.push(ResolvedClip {
            id: clip.id.clone(),
            asset: clip.asset.clone(),
            source_in,
            source_out,
            start: FrameTime(shot_start.0 + start_offset.0),
            end: FrameTime(shot_start.0 + start_offset.0 + clip_duration.0),
        });
    }

    let layers = shot
        .layers
        .iter()
        .map(|layer| {
            let start_offset = optional_frames(&layer.start, fps)?.unwrap_or(FrameTime(0));
            let layer_duration = optional_frames(&layer.duration, fps)?.unwrap_or(duration);
            Ok(ResolvedLayer {
                id: layer.id.clone(),
                kind: layer.kind.clone(),
                role: layer.role.clone(),
                anchor: layer.anchor.clone(),
                safe: layer.safe.clone(),
                src: layer.src.clone(),
                start: FrameTime(shot_start.0 + start_offset.0),
                end: FrameTime(shot_start.0 + start_offset.0 + layer_duration.0),
            })
        })
        .collect::<Result<Vec<_>, CwXmlError>>()?;
    let captions = shot
        .captions
        .iter()
        .map(|caption| ResolvedCaption {
            id: caption.id.clone(),
            source: caption.source.clone(),
            mode: caption.mode.clone(),
            anchor: caption.anchor.clone(),
            safe: caption.safe.clone(),
        })
        .collect();
    let constraints = shot
        .constraints
        .iter()
        .map(|constraint| ResolvedConstraint {
            id: constraint.id.clone(),
            kind: constraint.kind.clone(),
            target: constraint.target.clone(),
            value: constraint.value.clone(),
        })
        .collect();

    let mut animations = Vec::new();
    for animation in &shot.animations {
        let start_offset = animation
            .start
            .as_ref()
            .map(|value| parse_time(value, fps))
            .transpose()?
            .unwrap_or(FrameTime(0));
        let duration = required_frames(&animation.duration, fps)?;
        animations.push(ResolvedAnimation {
            id: animation.id.clone(),
            intent: animation.intent.clone(),
            direction: animation.direction.clone(),
            principle: animation.principle.clone(),
            start: FrameTime(shot_start.0 + start_offset.0),
            end: FrameTime(shot_start.0 + start_offset.0 + duration.0),
        });
    }

    let mut transitions = Vec::new();
    for transition in &shot.transitions {
        let duration = required_frames(&transition.duration, fps)?;
        let (start, end) = match transition.phase {
            TransitionPhase::In => (shot_start, FrameTime(shot_start.0 + duration.0)),
            TransitionPhase::Out => (FrameTime(shot_end.0 - duration.0), shot_end),
        };
        transitions.push(ResolvedTransition {
            phase: transition.phase,
            kind: transition.kind.clone(),
            start,
            end,
        });
    }

    Ok(ResolvedShot {
        id: shot.id.clone(),
        start: shot_start,
        end: shot_end,
        clips,
        layers,
        captions,
        constraints,
        animations,
        transitions,
    })
}

fn required_frames(value: &Option<String>, fps: Fps) -> Result<FrameTime, CwXmlError> {
    parse_time(value.as_deref().unwrap_or_default(), fps)
}

fn optional_frames(value: &Option<String>, fps: Fps) -> Result<Option<FrameTime>, CwXmlError> {
    value
        .as_ref()
        .map(|value| parse_time(value, fps))
        .transpose()
}

fn fmt_frame(value: FrameTime) -> String {
    format!("{:03}f", value.0)
}
