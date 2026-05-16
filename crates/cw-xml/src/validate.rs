use std::collections::{BTreeSet, HashSet};

use crate::diagnostic::DiagnosticReport;
use crate::ir::*;
use crate::time::{parse_time, Fps, FrameTime};

const LAYER_KINDS: &[&str] = &["text", "image", "video", "shape", "html"];
const ASSET_KINDS: &[&str] = &["video", "audio", "image", "text"];
const ANALYSIS_KINDS: &[&str] = &[
    "transcript",
    "speakers",
    "ocr",
    "faces",
    "saliency",
    "segmentation",
    "depth",
    "silence",
    "storyboard",
    "beat-grid",
    "music",
];
const EXPORT_BACKENDS: &[&str] = &["hybrid", "hyperframes", "ffmpeg"];
const ANCHORS: &[&str] = &[
    "center",
    "upper-third",
    "middle-third",
    "lower-third",
    "left-third",
    "center-third",
    "right-third",
];
const SAFE_AREAS: &[&str] = &["title", "action", "full"];
const COMPOSITIONS: &[&str] = &[
    "centered-title",
    "lower-third-caption",
    "rule-of-thirds-subject",
    "center",
    "upper-third",
    "middle-third",
    "lower-third",
    "left-third",
    "center-third",
    "right-third",
];
const INTENTS: &[&str] = &[
    "reveal",
    "hide",
    "emphasize",
    "move",
    "scale",
    "fade",
    "hold",
    "transition",
];
const PRINCIPLES: &[&str] = &[
    "anticipation",
    "follow-through",
    "overlap",
    "ease-in",
    "ease-out",
    "staging",
    "timing",
    "secondary-action",
];
const CONSTRAINT_KINDS: &[&str] = &[
    "safe-area",
    "avoid-ocr",
    "preserve-saliency",
    "preserve-segmentation",
    "avoid-depth-foreground",
    "maintain-contrast",
    "rule-of-thirds",
    "negative-space",
    "sync-to-beat",
    "story-arc",
];

pub fn validate(doc: &CwXmlDocument) -> DiagnosticReport {
    let mut report = DiagnosticReport::default();
    validate_root(doc, &mut report);
    validate_unsupported(doc, &mut report);
    validate_ids(doc, &mut report);
    validate_assets_and_analysis(doc, &mut report);

    let Some(fps) = doc.fps else {
        return report;
    };

    let analysis_ids: BTreeSet<_> = doc
        .analysis
        .iter()
        .map(|analysis| analysis.id.as_str())
        .collect();

    for sequence in &doc.sequences {
        validate_sequence(sequence, fps, &analysis_ids, &mut report);
    }

    report
}

fn validate_root(doc: &CwXmlDocument, report: &mut DiagnosticReport) {
    if doc.version.as_deref().unwrap_or_default().is_empty() {
        report.error("root <cw-xml> is missing required version attribute", None);
    }
    if doc.fps.is_none() {
        report.error("root <cw-xml> is missing required fps attribute", None);
    }
    if doc.resolution.is_none() {
        report.error(
            "root <cw-xml> is missing required resolution attribute like 1920x1080",
            None,
        );
    }
    if doc.aspect.as_deref().unwrap_or_default().is_empty() {
        report.error("root <cw-xml> is missing required aspect attribute", None);
    }
}

fn validate_unsupported(doc: &CwXmlDocument, report: &mut DiagnosticReport) {
    for unsupported in &doc.unsupported_elements {
        let message = match unsupported.name.as_str() {
            "html" | "css" | "script" | "style" | "div" | "span" => {
                format!(
                    "raw web element <{}> is not supported in CW XML v0",
                    unsupported.name
                )
            }
            _ => format!(
                "unsupported CW XML v0 element <{}>; use the editorial/layer/animation vocabulary",
                unsupported.name
            ),
        };
        report.error(message, Some(format!("inside {}", unsupported.context)));
    }
}

fn validate_ids(doc: &CwXmlDocument, report: &mut DiagnosticReport) {
    let mut ids = HashSet::new();
    for sequence in &doc.sequences {
        check_id(&mut ids, &sequence.id, "sequence", report);
        for scene in &sequence.scenes {
            check_id(&mut ids, &scene.id, "scene", report);
            for shot in &scene.shots {
                check_id(&mut ids, &shot.id, "shot", report);
                for clip in &shot.clips {
                    check_id(&mut ids, &clip.id, "clip", report);
                }
                for layer in &shot.layers {
                    check_id(&mut ids, &layer.id, "layer", report);
                }
                for caption in &shot.captions {
                    check_id(&mut ids, &caption.id, "caption", report);
                }
                for constraint in &shot.constraints {
                    check_id(&mut ids, &constraint.id, "constraint", report);
                }
                for animation in &shot.animations {
                    check_id(&mut ids, &animation.id, "animation", report);
                }
                for transition in &shot.transitions {
                    if let Some(id) = &transition.id {
                        check_id(&mut ids, id, "transition", report);
                    }
                }
            }
        }
    }
    for asset in &doc.assets {
        check_id(&mut ids, &asset.id, "asset", report);
    }
    for analysis in &doc.analysis {
        check_id(&mut ids, &analysis.id, "analysis", report);
    }
    for export in &doc.exports {
        check_id(&mut ids, &export.id, "export", report);
    }
}

fn check_id(ids: &mut HashSet<String>, id: &str, kind: &str, report: &mut DiagnosticReport) {
    if id.is_empty() {
        report.error(format!("{kind} is missing required id attribute"), None);
    } else if !ids.insert(id.to_string()) {
        report.error(
            format!("duplicate id `{id}`; IDs must be unique within a CW XML document"),
            Some(kind.to_string()),
        );
    }
}

fn validate_assets_and_analysis(doc: &CwXmlDocument, report: &mut DiagnosticReport) {
    let asset_ids: BTreeSet<_> = doc.assets.iter().map(|asset| asset.id.as_str()).collect();
    let analysis_ids: BTreeSet<_> = doc
        .analysis
        .iter()
        .map(|analysis| analysis.id.as_str())
        .collect();

    for asset in &doc.assets {
        require_known("asset kind", &asset.kind, ASSET_KINDS, &asset.id, report);
        if asset.src.is_empty() {
            report.error(
                format!("asset `{}` is missing required src attribute", asset.id),
                Some(asset.id.clone()),
            );
        }
    }

    for analysis in &doc.analysis {
        require_known(
            "analysis kind",
            &analysis.kind,
            ANALYSIS_KINDS,
            &analysis.id,
            report,
        );
        if analysis.src.is_empty() {
            report.error(
                format!(
                    "analysis `{}` is missing required src attribute",
                    analysis.id
                ),
                Some(analysis.id.clone()),
            );
        }
        if let Some(asset) = &analysis.asset {
            if !asset_ids.contains(asset.as_str()) {
                report.error(
                    format!(
                        "analysis `{}` references missing asset `{}`",
                        analysis.id, asset
                    ),
                    Some(analysis.id.clone()),
                );
            }
        }
    }

    for export in &doc.exports {
        if export.aspect.is_empty() {
            report.error(
                format!(
                    "export `{}` is missing required aspect attribute",
                    export.id
                ),
                Some(export.id.clone()),
            );
        }
        require_known(
            "export backend",
            &export.backend,
            EXPORT_BACKENDS,
            &export.id,
            report,
        );
    }

    for sequence in &doc.sequences {
        for scene in &sequence.scenes {
            for shot in &scene.shots {
                for clip in &shot.clips {
                    if clip.asset.is_empty() || !asset_ids.contains(clip.asset.as_str()) {
                        report.error(
                            format!(
                                "clip `{}` references missing asset `{}`",
                                clip.id, clip.asset
                            ),
                            Some(clip.id.clone()),
                        );
                    }
                }
                for caption in &shot.captions {
                    if caption.source.is_empty() || !analysis_ids.contains(caption.source.as_str())
                    {
                        report.error(
                            format!(
                                "caption `{}` references missing analysis source `{}`",
                                caption.id, caption.source
                            ),
                            Some(caption.id.clone()),
                        );
                    }
                }
            }
        }
    }
}

fn validate_sequence(
    sequence: &Sequence,
    fps: Fps,
    analysis_ids: &BTreeSet<&str>,
    report: &mut DiagnosticReport,
) {
    let sequence_duration =
        required_time(&sequence.duration, fps, "sequence", &sequence.id, report);
    let mut scene_total = FrameTime(0);

    for scene in &sequence.scenes {
        let scene_duration = validate_scene(scene, fps, sequence_duration, analysis_ids, report);
        if let Some(duration) = scene_duration {
            scene_total.0 = scene_total.0.saturating_add(duration.0);
        }
    }

    if let Some(sequence_duration) = sequence_duration {
        if scene_total > sequence_duration {
            report.error(
                format!(
                    "scene durations total {}f but sequence `{}` is {}f",
                    scene_total.0, sequence.id, sequence_duration.0
                ),
                Some(sequence.id.clone()),
            );
        }
    }
}

fn validate_scene(
    scene: &Scene,
    fps: Fps,
    sequence_duration: Option<FrameTime>,
    analysis_ids: &BTreeSet<&str>,
    report: &mut DiagnosticReport,
) -> Option<FrameTime> {
    warn_known(
        "composition",
        scene.composition.as_deref(),
        COMPOSITIONS,
        &scene.id,
        report,
    );
    let scene_duration = required_time(&scene.duration, fps, "scene", &scene.id, report);
    if let (Some(scene_duration), Some(sequence_duration)) = (scene_duration, sequence_duration) {
        if scene_duration > sequence_duration {
            report.error(
                format!(
                    "scene `{}` duration {}f exceeds parent sequence duration {}f",
                    scene.id, scene_duration.0, sequence_duration.0
                ),
                Some(scene.id.clone()),
            );
        }
    }

    let mut shot_total = FrameTime(0);
    for shot in &scene.shots {
        let shot_duration = validate_shot(shot, fps, scene_duration, analysis_ids, report);
        if let Some(duration) = shot_duration {
            shot_total.0 = shot_total.0.saturating_add(duration.0);
        }
    }
    if let Some(scene_duration) = scene_duration {
        if shot_total > scene_duration {
            report.error(
                format!(
                    "shot durations total {}f but scene `{}` is {}f",
                    shot_total.0, scene.id, scene_duration.0
                ),
                Some(scene.id.clone()),
            );
        }
    }

    scene_duration
}

fn validate_shot(
    shot: &Shot,
    fps: Fps,
    scene_duration: Option<FrameTime>,
    analysis_ids: &BTreeSet<&str>,
    report: &mut DiagnosticReport,
) -> Option<FrameTime> {
    warn_known(
        "composition",
        shot.composition.as_deref(),
        COMPOSITIONS,
        &shot.id,
        report,
    );
    let shot_duration = required_time(&shot.duration, fps, "shot", &shot.id, report);
    if let (Some(shot_duration), Some(scene_duration)) = (shot_duration, scene_duration) {
        if shot_duration > scene_duration {
            report.error(
                format!(
                    "shot `{}` duration {}f exceeds parent scene duration {}f",
                    shot.id, shot_duration.0, scene_duration.0
                ),
                Some(shot.id.clone()),
            );
        }
    }

    let layer_ids: BTreeSet<_> = shot.layers.iter().map(|layer| layer.id.as_str()).collect();
    let clip_ids: BTreeSet<_> = shot.clips.iter().map(|clip| clip.id.as_str()).collect();
    let caption_ids: BTreeSet<_> = shot
        .captions
        .iter()
        .map(|caption| caption.id.as_str())
        .collect();
    for clip in &shot.clips {
        let start =
            optional_time(&clip.start, fps, "clip start", &clip.id, report).unwrap_or(FrameTime(0));
        let duration = optional_time(&clip.duration, fps, "clip duration", &clip.id, report);
        let in_time = optional_time(&clip.in_time, fps, "clip in", &clip.id, report);
        let out_time = optional_time(&clip.out_time, fps, "clip out", &clip.id, report);
        if let (Some(in_time), Some(out_time)) = (in_time, out_time) {
            if out_time <= in_time {
                report.error(
                    format!(
                        "clip `{}` out time {}f must be after in time {}f",
                        clip.id, out_time.0, in_time.0
                    ),
                    Some(clip.id.clone()),
                );
            }
        }
        let effective_duration = duration.or_else(|| match (in_time, out_time) {
            (Some(in_time), Some(out_time)) if out_time > in_time => {
                Some(FrameTime(out_time.0 - in_time.0))
            }
            _ => shot_duration,
        });
        if let (Some(duration), Some(shot_duration)) = (effective_duration, shot_duration) {
            let end = FrameTime(start.0.saturating_add(duration.0));
            if end > shot_duration {
                report.error(
                    format!(
                        "clip `{}` range {}f-{}f exceeds shot duration {}f",
                        clip.id, start.0, end.0, shot_duration.0
                    ),
                    Some(clip.id.clone()),
                );
            }
        }
    }
    for layer in &shot.layers {
        validate_layer(layer, shot_duration, fps, report);
        warn_known(
            "anchor",
            layer.anchor.as_deref(),
            ANCHORS,
            &layer.id,
            report,
        );
        warn_known("safe", layer.safe.as_deref(), SAFE_AREAS, &layer.id, report);
    }
    for caption in &shot.captions {
        warn_known(
            "anchor",
            caption.anchor.as_deref(),
            ANCHORS,
            &caption.id,
            report,
        );
        warn_known(
            "safe",
            caption.safe.as_deref(),
            SAFE_AREAS,
            &caption.id,
            report,
        );
    }
    for constraint in &shot.constraints {
        validate_constraint(
            constraint,
            &layer_ids,
            &clip_ids,
            &caption_ids,
            analysis_ids,
            &shot.id,
            report,
        );
    }

    for animation in &shot.animations {
        validate_animation(animation, &layer_ids, shot_duration, fps, report);
    }
    for transition in &shot.transitions {
        validate_transition(transition, shot_duration, fps, &shot.id, report);
    }

    shot_duration
}

fn validate_layer(
    layer: &Layer,
    shot_duration: Option<FrameTime>,
    fps: Fps,
    report: &mut DiagnosticReport,
) {
    require_known("layer kind", &layer.kind, LAYER_KINDS, &layer.id, report);
    if layer.kind == "html" {
        let src = layer.src.as_deref().unwrap_or_default();
        if src.is_empty() {
            report.error(
                format!("html layer `{}` is missing required src attribute", layer.id),
                Some(layer.id.clone()),
            );
        } else {
            validate_html_layer_src(src, &layer.id, report);
        }
        if layer.duration.as_deref().unwrap_or_default().is_empty() {
            report.error(
                format!(
                    "html layer `{}` is missing required duration attribute",
                    layer.id
                ),
                Some(layer.id.clone()),
            );
        }
    }
    let start = optional_time(&layer.start, fps, "layer start", &layer.id, report)
        .unwrap_or(FrameTime(0));
    let duration = optional_time(&layer.duration, fps, "layer duration", &layer.id, report);
    if let (Some(duration), Some(shot_duration)) = (duration, shot_duration) {
        let end = FrameTime(start.0.saturating_add(duration.0));
        if end > shot_duration {
            report.error(
                format!(
                    "layer `{}` range {}f-{}f exceeds shot duration {}f",
                    layer.id, start.0, end.0, shot_duration.0
                ),
                Some(layer.id.clone()),
            );
        }
    }
}

fn validate_html_layer_src(src: &str, id: &str, report: &mut DiagnosticReport) {
    if src.starts_with('/')
        || src.contains("://")
        || src.split('/').any(|segment| segment == "..")
        || src.starts_with("data:")
        || src.starts_with("blob:")
    {
        report.error(
            format!("html layer `{id}` src `{src}` must be a project-local relative path"),
            Some(id.to_string()),
        );
        return;
    }
    let lower = src.to_ascii_lowercase();
    if !(lower.ends_with(".html") || lower.ends_with(".htm")) {
        report.error(
            format!("html layer `{id}` src `{src}` must point to an .html file"),
            Some(id.to_string()),
        );
    }
}

fn validate_constraint(
    constraint: &Constraint,
    layer_ids: &BTreeSet<&str>,
    clip_ids: &BTreeSet<&str>,
    caption_ids: &BTreeSet<&str>,
    analysis_ids: &BTreeSet<&str>,
    shot_id: &str,
    report: &mut DiagnosticReport,
) {
    require_known(
        "constraint kind",
        &constraint.kind,
        CONSTRAINT_KINDS,
        &constraint.id,
        report,
    );

    let Some(target) = constraint.target.as_deref() else {
        return;
    };
    if matches!(target, "shot" | "frame" | "all") {
        return;
    }
    if layer_ids.contains(target)
        || clip_ids.contains(target)
        || caption_ids.contains(target)
        || analysis_ids.contains(target)
    {
        return;
    }
    report.error(
        format!(
            "constraint `{}` target `{target}` does not resolve to a layer, clip, caption, analysis, or shot scope",
            constraint.id
        ),
        Some(shot_id.to_string()),
    );
}

fn validate_animation(
    animation: &Animation,
    layer_ids: &BTreeSet<&str>,
    shot_duration: Option<FrameTime>,
    fps: Fps,
    report: &mut DiagnosticReport,
) {
    require_known(
        "animation intent",
        &animation.intent,
        INTENTS,
        &animation.id,
        report,
    );
    warn_known(
        "animation principle",
        animation.principle.as_deref(),
        PRINCIPLES,
        &animation.id,
        report,
    );
    if animation.subject.is_empty() || !layer_ids.contains(animation.subject.as_str()) {
        report.error(
            format!(
                "animation `{}` subject `{}` does not resolve to a layer in the same shot",
                animation.id, animation.subject
            ),
            Some(animation.id.clone()),
        );
    }

    let start = optional_time(
        &animation.start,
        fps,
        "animation start",
        &animation.id,
        report,
    )
    .unwrap_or(FrameTime(0));
    let duration = required_time(&animation.duration, fps, "animation", &animation.id, report);
    if let (Some(duration), Some(shot_duration)) = (duration, shot_duration) {
        let end = FrameTime(start.0.saturating_add(duration.0));
        if end > shot_duration {
            report.error(
                format!(
                    "animation `{}` range {}f-{}f exceeds shot duration {}f",
                    animation.id, start.0, end.0, shot_duration.0
                ),
                Some(animation.id.clone()),
            );
        }
    }
}

fn validate_transition(
    transition: &Transition,
    shot_duration: Option<FrameTime>,
    fps: Fps,
    shot_id: &str,
    report: &mut DiagnosticReport,
) {
    if transition.kind.is_empty() {
        report.error(
            "transition is missing required kind attribute",
            Some(shot_id.to_string()),
        );
    }
    let duration = required_time(
        &transition.duration,
        fps,
        "transition",
        transition.id.as_deref().unwrap_or(shot_id),
        report,
    );
    if let (Some(duration), Some(shot_duration)) = (duration, shot_duration) {
        if duration > shot_duration {
            report.error(
                format!(
                    "transition duration {}f exceeds shot `{}` duration {}f",
                    duration.0, shot_id, shot_duration.0
                ),
                Some(shot_id.to_string()),
            );
        }
    }
}

fn required_time(
    value: &Option<String>,
    fps: Fps,
    label: &str,
    id: &str,
    report: &mut DiagnosticReport,
) -> Option<FrameTime> {
    match value {
        Some(value) => optional_time(&Some(value.clone()), fps, label, id, report),
        None => {
            report.error(
                format!("{label} `{id}` is missing required duration"),
                Some(id.to_string()),
            );
            None
        }
    }
}

fn optional_time(
    value: &Option<String>,
    fps: Fps,
    label: &str,
    id: &str,
    report: &mut DiagnosticReport,
) -> Option<FrameTime> {
    let value = value.as_ref()?;
    match parse_time(value, fps) {
        Ok(time) => Some(time),
        Err(err) => {
            report.error(format!("{label} `{id}` has {err}"), Some(id.to_string()));
            None
        }
    }
}

fn require_known(
    label: &str,
    value: &str,
    allowed: &[&str],
    context: &str,
    report: &mut DiagnosticReport,
) {
    if value.is_empty() || !allowed.contains(&value) {
        report.error(
            format!(
                "unknown {label} `{value}`; expected one of {}",
                allowed.join(", ")
            ),
            Some(context.to_string()),
        );
    }
}

fn warn_known(
    label: &str,
    value: Option<&str>,
    allowed: &[&str],
    context: &str,
    report: &mut DiagnosticReport,
) {
    let Some(value) = value else {
        return;
    };
    if !allowed.contains(&value) {
        report.warning(
            format!(
                "unknown {label} `{value}`; expected one of {}",
                allowed.join(", ")
            ),
            Some(context.to_string()),
        );
    }
}
