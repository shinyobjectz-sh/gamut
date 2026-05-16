use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diagnostic::{DiagnosticReport, Severity};
use crate::edit_ir::{compile_timeline, ColorwaveTimeline, ShotIr};
use crate::ir::CwXmlDocument;
use crate::time::{parse_time, Fps};
use crate::{validate, CwXmlError};

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct CwXmlTestSpec {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub target: TestTarget,
    #[serde(default)]
    pub aspect: Vec<AspectAssertions>,
    #[serde(default)]
    pub assets: AssetAssertions,
    #[serde(default)]
    pub timeline: TimelineAssertions,
    #[serde(default)]
    pub shot: Vec<ShotAssertions>,
    #[serde(default)]
    pub frame: Vec<FrameAssertions>,
    #[serde(default, rename = "box")]
    pub box_assertion: Vec<BoxAssertions>,
    #[serde(default)]
    pub evidence: Vec<EvidenceAssertions>,
    #[serde(default)]
    pub render: RenderAssertions,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct AspectAssertions {
    pub id: String,
    pub aspect: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct AssetAssertions {
    #[serde(default)]
    pub total: Option<usize>,
    #[serde(default)]
    pub videos: Option<usize>,
    #[serde(default)]
    pub audio: Option<usize>,
    #[serde(default)]
    pub images: Option<usize>,
    #[serde(default)]
    pub text: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TestTarget {
    #[serde(default)]
    pub xml: Option<String>,
    #[serde(default)]
    pub render_report: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TimelineAssertions {
    #[serde(default)]
    pub duration_frames: Option<u32>,
    #[serde(default)]
    pub sequences: Option<usize>,
    #[serde(default)]
    pub scenes: Option<usize>,
    #[serde(default)]
    pub shots: Option<usize>,
    #[serde(default)]
    pub clips: Option<usize>,
    #[serde(default)]
    pub layers: Option<usize>,
    #[serde(default)]
    pub captions: Option<usize>,
    #[serde(default)]
    pub constraints: Option<usize>,
    #[serde(default)]
    pub animations: Option<usize>,
    #[serde(default)]
    pub transitions: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ShotAssertions {
    pub id: String,
    #[serde(default)]
    pub composition: Option<String>,
    #[serde(default)]
    pub duration_frames: Option<u32>,
    #[serde(default)]
    pub min_clips: Option<usize>,
    #[serde(default)]
    pub min_layers: Option<usize>,
    #[serde(default)]
    pub constraints: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct FrameAssertions {
    pub at: String,
    #[serde(default)]
    pub require_rendered: bool,
    #[serde(default)]
    pub min_thirds: Option<f32>,
    #[serde(default)]
    pub min_contrast: Option<f32>,
    #[serde(default)]
    pub max_busyness: Option<f32>,
    #[serde(default)]
    pub min_subject_prominence: Option<f32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct BoxAssertions {
    pub at: String,
    pub target: String,
    #[serde(default)]
    pub required_visible: bool,
    #[serde(default)]
    pub text_not_clipped: bool,
    #[serde(default)]
    pub min_contrast: Option<f32>,
    #[serde(default)]
    pub safe_area: Option<String>,
    #[serde(default)]
    pub max_overlap: Option<f32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct EvidenceAssertions {
    pub analysis: String,
    pub kind: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RenderAssertions {
    #[serde(default)]
    pub require_pass: bool,
    #[serde(default)]
    pub min_size_bytes: Option<u64>,
    #[serde(default)]
    pub probed_duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct CwXmlTestEvidence {
    #[serde(default)]
    pub render_report: Option<Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CwXmlTestReport {
    pub ok: bool,
    pub diagnostics: DiagnosticReport,
    pub assertions: Vec<CwXmlTestAssertion>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CwXmlTestAssertion {
    pub id: String,
    pub passed: bool,
    pub severity: Severity,
    pub message: String,
    pub aspect: Option<String>,
    pub frame: Option<u32>,
    pub target: Option<String>,
}

pub fn parse_test_spec(toml_text: &str) -> Result<CwXmlTestSpec, CwXmlError> {
    Ok(toml::from_str(toml_text)?)
}

pub fn run_cw_xml_tests(
    doc: &CwXmlDocument,
    spec: &CwXmlTestSpec,
    evidence: CwXmlTestEvidence,
) -> Result<CwXmlTestReport, CwXmlError> {
    let mut diagnostics = validate(doc);
    if diagnostics.has_errors() {
        return Ok(CwXmlTestReport {
            ok: false,
            diagnostics,
            assertions: Vec::new(),
        });
    }

    let timeline = compile_timeline(doc)?;
    let mut assertions = Vec::new();
    assert_aspects(
        &spec.aspect,
        evidence.render_report.as_ref(),
        &mut assertions,
    );
    assert_assets(doc, &spec.assets, &mut assertions);
    assert_timeline(&timeline, &spec.timeline, &mut assertions);
    assert_shots(&timeline, &spec.shot, &mut assertions);
    assert_render(
        &spec.render,
        evidence.render_report.as_ref(),
        &mut assertions,
    );
    assert_frames(
        &spec.frame,
        doc.fps.expect("validated document has fps"),
        evidence.render_report.as_ref(),
        &mut assertions,
    );
    assert_boxes(
        &spec.box_assertion,
        doc.fps.expect("validated document has fps"),
        evidence.render_report.as_ref(),
        &mut assertions,
    );
    assert_evidence(
        doc,
        &spec.evidence,
        evidence.render_report.as_ref(),
        &mut assertions,
    );

    for assertion in &assertions {
        if !assertion.passed {
            let context = Some(format!("cwtest:{}", assertion.id));
            match assertion.severity {
                Severity::Error => diagnostics.error(assertion.message.clone(), context),
                Severity::Warning => diagnostics.warning(assertion.message.clone(), context),
            }
        }
    }

    Ok(CwXmlTestReport {
        ok: !diagnostics.has_errors(),
        diagnostics,
        assertions,
    })
}

fn assert_aspects(
    expected: &[AspectAssertions],
    render_report: Option<&Value>,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    if expected.is_empty() {
        return;
    }
    let Some(report) = render_report else {
        assertions.push(fail(
            "aspect.report",
            "aspect assertions require render_report evidence",
        ));
        return;
    };
    let width = report.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
    let height = report.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
    let aspect = report.get("aspect").and_then(Value::as_str).unwrap_or("");
    let matched = expected
        .iter()
        .any(|item| item.width == width && item.height == height && item.aspect == aspect);
    assertions.push(assertion(
        "aspect.rendered",
        matched,
        format!("rendered aspect {aspect} at {width}x{height} is declared"),
        format!("rendered aspect {aspect} at {width}x{height} is not declared in cwtest"),
    ));
}

fn assert_assets(
    doc: &CwXmlDocument,
    expected: &AssetAssertions,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    assert_eq_value("assets.total", expected.total, doc.assets.len(), assertions);
    assert_eq_value(
        "assets.videos",
        expected.videos,
        count_assets(doc, "video"),
        assertions,
    );
    assert_eq_value(
        "assets.audio",
        expected.audio,
        count_assets(doc, "audio"),
        assertions,
    );
    assert_eq_value(
        "assets.images",
        expected.images,
        count_assets(doc, "image"),
        assertions,
    );
    assert_eq_value(
        "assets.text",
        expected.text,
        count_assets(doc, "text"),
        assertions,
    );
}

fn count_assets(doc: &CwXmlDocument, kind: &str) -> usize {
    doc.assets.iter().filter(|asset| asset.kind == kind).count()
}

fn assert_timeline(
    timeline: &ColorwaveTimeline,
    expected: &TimelineAssertions,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    let actual = summarize_timeline(timeline);
    assert_eq_value(
        "timeline.duration_frames",
        expected.duration_frames,
        actual.duration_frames,
        assertions,
    );
    assert_eq_value(
        "timeline.sequences",
        expected.sequences,
        actual.sequences,
        assertions,
    );
    assert_eq_value(
        "timeline.scenes",
        expected.scenes,
        actual.scenes,
        assertions,
    );
    assert_eq_value("timeline.shots", expected.shots, actual.shots, assertions);
    assert_eq_value("timeline.clips", expected.clips, actual.clips, assertions);
    assert_eq_value(
        "timeline.layers",
        expected.layers,
        actual.layers,
        assertions,
    );
    assert_eq_value(
        "timeline.captions",
        expected.captions,
        actual.captions,
        assertions,
    );
    assert_eq_value(
        "timeline.constraints",
        expected.constraints,
        actual.constraints,
        assertions,
    );
    assert_eq_value(
        "timeline.animations",
        expected.animations,
        actual.animations,
        assertions,
    );
    assert_eq_value(
        "timeline.transitions",
        expected.transitions,
        actual.transitions,
        assertions,
    );
}

fn assert_shots(
    timeline: &ColorwaveTimeline,
    expected: &[ShotAssertions],
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    for expected in expected {
        let Some(shot) = find_shot(timeline, &expected.id) else {
            assertions.push(fail(
                format!("shot.{}", expected.id),
                format!("expected shot `{}` to exist", expected.id),
            ));
            continue;
        };
        if let Some(composition) = &expected.composition {
            assertions.push(assertion(
                format!("shot.{}.composition", expected.id),
                shot.composition.as_deref() == Some(composition.as_str()),
                format!("shot `{}` composition is `{composition}`", expected.id),
                format!(
                    "shot `{}` composition expected `{composition}`, got `{}`",
                    expected.id,
                    shot.composition.as_deref().unwrap_or("none")
                ),
            ));
        }
        if let Some(duration) = expected.duration_frames {
            let actual = shot.end_frame.saturating_sub(shot.start_frame);
            assertions.push(assertion(
                format!("shot.{}.duration_frames", expected.id),
                actual == duration,
                format!("shot `{}` duration is {duration}f", expected.id),
                format!(
                    "shot `{}` duration expected {duration}f, got {actual}f",
                    expected.id
                ),
            ));
        }
        assert_min_value(
            format!("shot.{}.min_clips", expected.id),
            expected.min_clips,
            shot.clips.len(),
            assertions,
        );
        assert_min_value(
            format!("shot.{}.min_layers", expected.id),
            expected.min_layers,
            shot.layers.len(),
            assertions,
        );
        for kind in &expected.constraints {
            let present = shot
                .constraints
                .iter()
                .any(|constraint| &constraint.kind == kind);
            assertions.push(assertion(
                format!("shot.{}.constraint.{}", expected.id, kind),
                present,
                format!("shot `{}` has `{kind}` constraint", expected.id),
                format!("shot `{}` is missing `{kind}` constraint", expected.id),
            ));
        }
    }
}

fn assert_render(
    expected: &RenderAssertions,
    render_report: Option<&Value>,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    if !expected.require_pass
        && expected.min_size_bytes.is_none()
        && expected.probed_duration_ms.is_none()
    {
        return;
    }
    let Some(report) = render_report else {
        assertions.push(fail(
            "render.report",
            "render assertions require render_report evidence",
        ));
        return;
    };
    if expected.require_pass {
        let pass = report.get("pass").and_then(Value::as_bool).unwrap_or(false);
        assertions.push(assertion(
            "render.pass",
            pass,
            "render report passed",
            "render report did not pass",
        ));
    }
    if let Some(min_size) = expected.min_size_bytes {
        let size = report
            .get("size_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        assertions.push(assertion(
            "render.min_size_bytes",
            size >= min_size,
            format!("render size {size} bytes >= {min_size}"),
            format!("render size expected >= {min_size} bytes, got {size}"),
        ));
    }
    if let Some(duration) = expected.probed_duration_ms {
        let actual = report
            .get("probed_duration_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        assertions.push(assertion(
            "render.probed_duration_ms",
            actual == duration,
            format!("render probed duration is {duration}ms"),
            format!("render probed duration expected {duration}ms, got {actual}ms"),
        ));
    }
}

fn assert_frames(
    expected: &[FrameAssertions],
    fps: Fps,
    render_report: Option<&Value>,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    for expected in expected {
        let id = format!("frame.{}", expected.at);
        let frame = match parse_time(&expected.at, fps) {
            Ok(frame) => frame.0,
            Err(err) => {
                assertions.push(fail(id, format!("frame assertion has invalid time: {err}")));
                continue;
            }
        };
        if expected.require_rendered {
            let rendered = render_report
                .and_then(|report| report.get("pass"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            assertions.push(assertion(
                format!("frame.{frame}.rendered"),
                rendered,
                format!("frame {frame} belongs to a passing render"),
                format!("frame {frame} requires passing render evidence"),
            ));
        }
        let thresholds = [
            ("thirds", expected.min_thirds, true),
            ("contrast", expected.min_contrast, true),
            ("busyness", expected.max_busyness, false),
            ("subject_prominence", expected.min_subject_prominence, true),
        ];
        for (score_name, threshold, is_min) in thresholds {
            let Some(threshold) = threshold else {
                continue;
            };
            let Some(score) = find_frame_score(render_report, frame, score_name) else {
                assertions.push(fail(
                    format!("frame.{frame}.{score_name}"),
                    format!("frame {frame} requires `{score_name}` digest evidence"),
                ));
                continue;
            };
            let passed = if is_min {
                score >= threshold
            } else {
                score <= threshold
            };
            let op = if is_min { ">=" } else { "<=" };
            assertions.push(warning_assertion(
                format!("frame.{frame}.{score_name}"),
                passed,
                format!("frame {frame} {score_name} {score:.3} {op} {threshold:.3}"),
                format!("frame {frame} {score_name} expected {op} {threshold:.3}, got {score:.3}"),
                Some(frame),
                None,
            ));
        }
    }
}

fn assert_boxes(
    expected: &[BoxAssertions],
    fps: Fps,
    render_report: Option<&Value>,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    for expected in expected {
        let frame = match parse_time(&expected.at, fps) {
            Ok(frame) => frame.0,
            Err(err) => {
                assertions.push(fail(
                    format!("box.{}.{}", expected.at, expected.target),
                    format!("box assertion has invalid time: {err}"),
                ));
                continue;
            }
        };
        let Some(layer) = find_render_layer(render_report, frame, &expected.target) else {
            assertions.push(fail_with_meta(
                format!("box.{frame}.{}.present", expected.target),
                format!(
                    "frame {frame} requires render-map evidence for `{}`",
                    expected.target
                ),
                Some(frame),
                Some(expected.target.clone()),
            ));
            continue;
        };
        if expected.required_visible {
            let visible = layer
                .get("visible")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            assertions.push(assertion_with_meta(
                format!("box.{frame}.{}.visible", expected.target),
                visible,
                format!("frame {frame} `{}` is visible", expected.target),
                format!("frame {frame} `{}` is not visible", expected.target),
                Some(frame),
                Some(expected.target.clone()),
            ));
        }
        if expected.text_not_clipped {
            let clipped = layer
                .get("clipped")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            assertions.push(assertion_with_meta(
                format!("box.{frame}.{}.not_clipped", expected.target),
                !clipped,
                format!("frame {frame} `{}` is not clipped", expected.target),
                format!("frame {frame} `{}` is clipped", expected.target),
                Some(frame),
                Some(expected.target.clone()),
            ));
        }
        if let Some(min_contrast) = expected.min_contrast {
            let contrast = layer.get("contrast").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            assertions.push(assertion_with_meta(
                format!("box.{frame}.{}.contrast", expected.target),
                contrast >= min_contrast,
                format!(
                    "frame {frame} `{}` contrast {contrast:.2} >= {min_contrast:.2}",
                    expected.target
                ),
                format!(
                    "frame {frame} `{}` contrast expected >= {min_contrast:.2}, got {contrast:.2}",
                    expected.target
                ),
                Some(frame),
                Some(expected.target.clone()),
            ));
        }
        if let Some(safe_area) = &expected.safe_area {
            let contained = layer
                .get("safe_area_contains")
                .and_then(|safe| safe.get(safe_area))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            assertions.push(assertion_with_meta(
                format!("box.{frame}.{}.safe_area", expected.target),
                contained,
                format!(
                    "frame {frame} `{}` stays inside {safe_area} safe area",
                    expected.target
                ),
                format!(
                    "frame {frame} `{}` escapes {safe_area} safe area",
                    expected.target
                ),
                Some(frame),
                Some(expected.target.clone()),
            ));
        }
        if let Some(max_overlap) = expected.max_overlap {
            let overlap = max_layer_overlap(render_report, frame, &expected.target);
            assertions.push(assertion_with_meta(
                format!("box.{frame}.{}.overlap", expected.target),
                overlap <= max_overlap,
                format!(
                    "frame {frame} `{}` max overlap {overlap:.3} <= {max_overlap:.3}",
                    expected.target
                ),
                format!(
                    "frame {frame} `{}` max overlap expected <= {max_overlap:.3}, got {overlap:.3}",
                    expected.target
                ),
                Some(frame),
                Some(expected.target.clone()),
            ));
        }
    }
}

fn assert_evidence(
    doc: &CwXmlDocument,
    expected: &[EvidenceAssertions],
    render_report: Option<&Value>,
    assertions: &mut Vec<CwXmlTestAssertion>,
) {
    for expected in expected {
        let in_doc = doc
            .analysis
            .iter()
            .any(|analysis| analysis.id == expected.analysis && analysis.kind == expected.kind);
        let in_report = render_report
            .and_then(|report| report.get("analysis_evidence"))
            .and_then(Value::as_array)
            .map(|items| {
                items.iter().any(|item| {
                    item.get("id").and_then(Value::as_str) == Some(expected.analysis.as_str())
                        && item.get("kind").and_then(Value::as_str) == Some(expected.kind.as_str())
                })
            })
            .unwrap_or(false);
        let passed = !expected.required || (in_doc && in_report);
        assertions.push(assertion(
            format!("evidence.{}", expected.analysis),
            passed,
            format!(
                "analysis `{}` ({}) is present in CW XML and eval evidence",
                expected.analysis, expected.kind
            ),
            format!(
                "analysis `{}` ({}) is required but missing from CW XML or eval evidence",
                expected.analysis, expected.kind
            ),
        ));
    }
}

fn find_frame_score(render_report: Option<&Value>, frame: u32, score_name: &str) -> Option<f32> {
    let report = render_report?;
    let digests = report.get("frame_digests").and_then(Value::as_array)?;
    let digest = digests.iter().find(|digest| {
        digest
            .get("frame")
            .and_then(Value::as_u64)
            .map(|value| value == u64::from(frame))
            .unwrap_or(false)
    })?;
    digest
        .get("scores")
        .and_then(|scores| scores.get(score_name))
        .and_then(Value::as_f64)
        .map(|value| value as f32)
}

fn find_render_layer<'a>(
    render_report: Option<&'a Value>,
    frame: u32,
    target: &str,
) -> Option<&'a Value> {
    let report = render_report?;
    let sampled = report.get("sampled_frames").and_then(Value::as_array)?;
    let sample = sampled.iter().find(|sample| {
        sample
            .get("frame")
            .and_then(Value::as_u64)
            .map(|value| value == u64::from(frame))
            .unwrap_or(false)
    })?;
    sample
        .get("render_map")
        .and_then(|map| map.get("layers"))
        .and_then(Value::as_array)?
        .iter()
        .find(|layer| layer.get("id").and_then(Value::as_str) == Some(target))
}

fn max_layer_overlap(render_report: Option<&Value>, frame: u32, target: &str) -> f32 {
    let Some(report) = render_report else {
        return 1.0;
    };
    let Some(target_layer) = find_render_layer(Some(report), frame, target) else {
        return 1.0;
    };
    let Some(target_box) = target_layer.get("box") else {
        return 1.0;
    };
    let Some(sample) = report
        .get("sampled_frames")
        .and_then(Value::as_array)
        .and_then(|samples| {
            samples.iter().find(|sample| {
                sample.get("frame").and_then(Value::as_u64) == Some(u64::from(frame))
            })
        })
    else {
        return 1.0;
    };
    let target_rect = rect_from_value(target_box);
    sample
        .get("render_map")
        .and_then(|map| map.get("layers"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|layer| layer.get("id").and_then(Value::as_str) != Some(target))
        .filter(|layer| {
            layer
                .get("visible")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .filter(|layer| {
            matches!(
                layer.get("kind").and_then(Value::as_str),
                Some("text") | Some("caption")
            )
        })
        .filter_map(|layer| layer.get("box").map(rect_from_value))
        .map(|rect| rect_overlap_ratio(target_rect, rect))
        .fold(0.0, f32::max)
}

fn rect_from_value(value: &Value) -> (f32, f32, f32, f32) {
    (
        value.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        value.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        value.get("w").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        value.get("h").and_then(Value::as_f64).unwrap_or(0.0) as f32,
    )
}

fn rect_overlap_ratio(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> f32 {
    let ax2 = a.0 + a.2;
    let ay2 = a.1 + a.3;
    let bx2 = b.0 + b.2;
    let by2 = b.1 + b.3;
    let ix = (ax2.min(bx2) - a.0.max(b.0)).max(0.0);
    let iy = (ay2.min(by2) - a.1.max(b.1)).max(0.0);
    let intersection = ix * iy;
    let area = (a.2 * a.3).max(0.0001);
    (intersection / area).clamp(0.0, 1.0)
}

#[derive(Default)]
struct TimelineSummary {
    duration_frames: u32,
    sequences: usize,
    scenes: usize,
    shots: usize,
    clips: usize,
    layers: usize,
    captions: usize,
    constraints: usize,
    animations: usize,
    transitions: usize,
}

fn summarize_timeline(timeline: &ColorwaveTimeline) -> TimelineSummary {
    let mut summary = TimelineSummary {
        duration_frames: timeline.project.duration_frames,
        sequences: timeline.sequences.len(),
        ..TimelineSummary::default()
    };
    for sequence in &timeline.sequences {
        summary.scenes += sequence.scenes.len();
        for scene in &sequence.scenes {
            summary.shots += scene.shots.len();
            for shot in &scene.shots {
                summary.clips += shot.clips.len();
                summary.layers += shot.layers.len();
                summary.captions += shot.captions.len();
                summary.constraints += shot.constraints.len();
                summary.animations += shot.animations.len();
                summary.transitions += shot.transitions.len();
            }
        }
    }
    summary
}

fn find_shot<'a>(timeline: &'a ColorwaveTimeline, id: &str) -> Option<&'a ShotIr> {
    timeline
        .sequences
        .iter()
        .flat_map(|sequence| &sequence.scenes)
        .flat_map(|scene| &scene.shots)
        .find(|shot| shot.id == id)
}

fn assert_eq_value<T>(
    id: impl Into<String>,
    expected: Option<T>,
    actual: T,
    assertions: &mut Vec<CwXmlTestAssertion>,
) where
    T: Copy + PartialEq + std::fmt::Display,
{
    let Some(expected) = expected else {
        return;
    };
    let id = id.into();
    assertions.push(assertion(
        id.clone(),
        actual == expected,
        format!("{id} is {expected}"),
        format!("{id} expected {expected}, got {actual}"),
    ));
}

fn assert_min_value<T>(
    id: impl Into<String>,
    expected: Option<T>,
    actual: T,
    assertions: &mut Vec<CwXmlTestAssertion>,
) where
    T: Copy + PartialOrd + std::fmt::Display,
{
    let Some(expected) = expected else {
        return;
    };
    let id = id.into();
    assertions.push(assertion(
        id.clone(),
        actual >= expected,
        format!("{id} is at least {expected}"),
        format!("{id} expected at least {expected}, got {actual}"),
    ));
}

fn assertion(
    id: impl Into<String>,
    passed: bool,
    pass: impl Into<String>,
    fail: impl Into<String>,
) -> CwXmlTestAssertion {
    assertion_with_meta(id, passed, pass, fail, None, None)
}

fn assertion_with_meta(
    id: impl Into<String>,
    passed: bool,
    pass: impl Into<String>,
    fail: impl Into<String>,
    frame: Option<u32>,
    target: Option<String>,
) -> CwXmlTestAssertion {
    CwXmlTestAssertion {
        id: id.into(),
        passed,
        severity: Severity::Error,
        message: if passed { pass.into() } else { fail.into() },
        aspect: None,
        frame,
        target,
    }
}

fn warning_assertion(
    id: impl Into<String>,
    passed: bool,
    pass: impl Into<String>,
    fail: impl Into<String>,
    frame: Option<u32>,
    target: Option<String>,
) -> CwXmlTestAssertion {
    CwXmlTestAssertion {
        id: id.into(),
        passed,
        severity: Severity::Warning,
        message: if passed { pass.into() } else { fail.into() },
        aspect: None,
        frame,
        target,
    }
}

fn fail(id: impl Into<String>, message: impl Into<String>) -> CwXmlTestAssertion {
    fail_with_meta(id, message, None, None)
}

fn fail_with_meta(
    id: impl Into<String>,
    message: impl Into<String>,
    frame: Option<u32>,
    target: Option<String>,
) -> CwXmlTestAssertion {
    CwXmlTestAssertion {
        id: id.into(),
        passed: false,
        severity: Severity::Error,
        message: message.into(),
        aspect: None,
        frame,
        target,
    }
}
