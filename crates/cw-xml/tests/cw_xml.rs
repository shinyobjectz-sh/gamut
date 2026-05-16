use assert_cmd::prelude::*;
use cw_xml::{
    compile_document, parse_document, parse_test_spec, parse_time, resolve_timeline,
    run_cw_xml_tests, validate, write_compile_package, CwXmlTestEvidence, Fps, FrameTime, Severity,
};
use predicates::prelude::*;
use std::process::Command;

const VALID_XML: &str = r#"
<cw-xml version="0.1" fps="30" resolution="1920x1080" aspect="16:9">
  <sequence id="main" duration="4s">
    <scene id="intro" duration="4s">
      <shot id="title-reveal" duration="4s" composition="centered-title">
        <layer id="headline" kind="text" role="title" anchor="center" safe="title">
          <text>Build Motion Like Film</text>
        </layer>
        <animation id="headline-reveal" subject="headline" intent="reveal" principle="anticipation" direction="up" start="12f" duration="24f" />
        <transition-out kind="fade" duration="12f" />
      </shot>
    </scene>
  </sequence>
</cw-xml>
"#;

#[test]
fn parses_frames_seconds_and_timecode() {
    assert_eq!(parse_time("12f", Fps(24)).unwrap(), FrameTime(12));
    assert_eq!(parse_time("4s", Fps(30)).unwrap(), FrameTime(120));
    assert_eq!(parse_time("0.5s", Fps(60)).unwrap(), FrameTime(30));
    assert_eq!(parse_time("00:00:04:12", Fps(30)).unwrap(), FrameTime(132));
    assert!(parse_time("0.333s", Fps(24)).is_err());
}

#[test]
fn valid_minimal_cw_xml_parses_and_validates() {
    let doc = parse_document(VALID_XML).unwrap();
    let report = validate(&doc);
    assert_eq!(report.error_count(), 0, "{report}");
}

#[test]
fn duplicate_ids_are_validation_errors() {
    let xml = VALID_XML.replace("id=\"headline-reveal\"", "id=\"headline\"");
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error && d.message.contains("duplicate id `headline`")));
}

#[test]
fn missing_animation_subject_is_validation_error() {
    let xml = VALID_XML.replace("subject=\"headline\"", "subject=\"missing\"");
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == Severity::Error && d.message.contains("does not resolve to a layer")
    }));
}

#[test]
fn animation_beyond_shot_boundary_is_error() {
    let xml = VALID_XML.replace(
        "start=\"12f\" duration=\"24f\"",
        "start=\"110f\" duration=\"24f\"",
    );
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report
        .diagnostics
        .iter()
        .any(|d| { d.severity == Severity::Error && d.message.contains("exceeds shot duration") }));
}

#[test]
fn unknown_composition_anchor_and_safe_terms_warn() {
    let xml = VALID_XML
        .replace(
            "composition=\"centered-title\"",
            "composition=\"hero-css-grid\"",
        )
        .replace("anchor=\"center\"", "anchor=\"top-left-px\"")
        .replace("safe=\"title\"", "safe=\"margin-box\"");
    let report = validate(&parse_document(&xml).unwrap());
    assert_eq!(report.error_count(), 0, "{report}");
    assert_eq!(report.warning_count(), 3, "{report}");
}

#[test]
fn constraints_use_canonical_gamut_vocabulary() {
    let xml = VALID_XML.replace(
        "<animation id=\"headline-reveal\"",
        "<constraint id=\"thirds\" kind=\"rule-of-thirds\" target=\"headline\" value=\"right-third\" />\n        <animation id=\"headline-reveal\"",
    );
    let report = validate(&parse_document(&xml).unwrap());
    assert_eq!(report.error_count(), 0, "{report}");

    let xml = xml.replace("kind=\"rule-of-thirds\"", "kind=\"css-grid\"");
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == Severity::Error && d.message.contains("unknown constraint kind")
    }));
}

#[test]
fn accepts_storyboard_beat_grid_and_beat_sync_constraints() {
    let xml = r#"
<cw-xml version="0.1" fps="30" resolution="1920x1080" aspect="16:9">
  <assets>
    <asset id="footage" kind="video" src="fixtures/city.mp4" />
    <asset id="music-bed" kind="audio" src="data:audio/wav;base64,UklGRiQAAABXQVZFZm10IBAAAAABAAEAESsAACJWAAACABAAZGF0YQAAAAA=" />
  </assets>
  <analysis>
    <storyboard id="storyboard-main" src="fixtures/storyboard.json" />
    <beat-grid id="beat-grid-main" asset="music-bed" src="fixtures/beat-grid.json" />
  </analysis>
  <sequence id="main" duration="4s">
    <scene id="intro" duration="4s">
      <shot id="city" duration="4s" composition="rule-of-thirds-subject">
        <clip id="city-bed" asset="footage" duration="120f" in="0f" out="120f" sync="beat-grid-main" />
        <layer id="headline" kind="text" role="title" anchor="upper-third" safe="title"><text>Portland moves in layers</text></layer>
        <constraint id="sync-cut" kind="sync-to-beat" target="city-bed" value="beat-grid-main" />
        <constraint id="story" kind="story-arc" target="storyboard-main" value="opening" />
      </shot>
    </scene>
  </sequence>
</cw-xml>
"#;
    let doc = parse_document(xml).unwrap();
    let report = validate(&doc);
    assert_eq!(report.error_count(), 0, "{report}");
}

#[test]
fn raw_web_elements_are_errors() {
    let xml = VALID_XML.replace("<text>Build Motion Like Film</text>", "<html>nope</html>");
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == Severity::Error && d.message.contains("raw web element <html>")
    }));
}

#[test]
fn html_layers_are_external_frame_timed_overlays() {
    let xml = r#"
<cw-xml version="0.1" fps="30" resolution="1920x1080" aspect="16:9">
  <sequence id="main" duration="3s">
    <scene id="intro" duration="3s">
      <shot id="opening" duration="3s">
        <layer id="headline-motion" kind="html" src="overlays/headline.html" start="12f" duration="60f" safe="title" />
      </shot>
    </scene>
  </sequence>
</cw-xml>
"#;
    let doc = parse_document(xml).unwrap();
    let report = validate(&doc);
    assert_eq!(report.error_count(), 0, "{report}");

    let package = compile_document(&doc).unwrap();
    let layer = &package.edit_ir.sequences[0].scenes[0].shots[0].layers[0];
    assert_eq!(layer.kind, "html");
    assert_eq!(layer.src.as_deref(), Some("overlays/headline.html"));
    assert_eq!(layer.timeline_start_frame, 12);
    assert_eq!(layer.timeline_end_frame, 72);

    let timeline = resolve_timeline(&doc).unwrap().format_text();
    assert!(timeline.contains(
        "Layer headline-motion html/none 012f-072f anchor=none safe=title src=overlays/headline.html"
    ));
}

#[test]
fn html_layers_reject_inline_or_unsafe_sources() {
    let xml = VALID_XML.replace(
        "<layer id=\"headline\" kind=\"text\" role=\"title\" anchor=\"center\" safe=\"title\">\n          <text>Build Motion Like Film</text>\n        </layer>",
        "<layer id=\"headline\" kind=\"html\" src=\"../bad.js\" duration=\"120f\" />",
    );
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == Severity::Error && d.message.contains("project-local relative path")
    }));

    let xml = xml.replace("../bad.js", "overlays/bad.js");
    let report = validate(&parse_document(&xml).unwrap());
    assert!(report.diagnostics.iter().any(|d| {
        d.severity == Severity::Error && d.message.contains("must point to an .html file")
    }));
}

#[test]
fn timeline_prints_stable_frame_ranges() {
    let doc = parse_document(VALID_XML).unwrap();
    let timeline = resolve_timeline(&doc).unwrap().format_text();
    assert!(timeline.contains("Duration: 120f / 4.000s"));
    assert!(timeline.contains("Sequence main 000f-120f"));
    assert!(timeline.contains("Scene intro 000f-120f"));
    assert!(timeline.contains("Shot title-reveal 000f-120f"));
    assert!(timeline.contains("Layer headline text/title anchor=center safe=title"));
    assert!(
        timeline.contains("Animation headline-reveal reveal/up 012f-036f principle=anticipation")
    );
    assert!(timeline.contains("Transition out fade 108f-120f"));
}

#[test]
fn cli_validate_exits_zero_for_example() {
    let mut cmd = Command::cargo_bin("cw-xml").unwrap();
    cmd.args(["validate", "examples/launch-promo.xml"])
        .assert()
        .success()
        .stdout(predicate::str::contains("No validation issues."));
}

#[test]
fn cli_validate_exits_one_for_invalid_fixture() {
    let mut cmd = Command::cargo_bin("cw-xml").unwrap();
    cmd.args(["validate", "tests/fixtures/invalid.xml"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("does not resolve to a layer"));
}

#[test]
fn footage_hybrid_compiles_to_ffmpeg_and_hyperframes_plans() {
    let xml = std::fs::read_to_string("examples/footage-hybrid.xml").unwrap();
    let doc = parse_document(&xml).unwrap();
    let package = compile_document(&doc).unwrap();

    assert_eq!(package.checks.clip_count, 1);
    assert!(package.checks.ffmpeg_enabled);
    assert!(package.checks.hyperframes_enabled);
    assert_eq!(package.ffmpeg_plan.operations.len(), 1);
    assert_eq!(
        package.ffmpeg_plan.operations[0].src,
        "fixtures/interview-a.mp4"
    );
    assert!(package.ffmpeg_plan.script.contains("ffmpeg -y -ss 252.267"));
    assert!(package
        .hyperframes_plan
        .html
        .contains("window.__timelines[\"cw-xml-main\"]"));
}

#[test]
fn clip_start_and_duration_compile_to_timeline_range() {
    let xml = r#"
<cw-xml version="0.1" fps="30" resolution="1920x1080" aspect="16:9">
  <assets>
    <asset id="take-a" kind="video" src="fixtures/interview-a.mp4" />
  </assets>
  <sequence id="main" duration="4s">
    <scene id="intro" duration="4s">
      <shot id="media" duration="4s">
        <clip id="take-a-cut" asset="take-a" start="30f" duration="60f" in="10f" out="90f" />
      </shot>
    </scene>
  </sequence>
</cw-xml>
"#;
    let package = compile_document(&parse_document(xml).unwrap()).unwrap();
    let clip = &package.edit_ir.sequences[0].scenes[0].shots[0].clips[0];

    assert_eq!(clip.source_in_frame, 10);
    assert_eq!(clip.source_out_frame, 90);
    assert_eq!(clip.timeline_start_frame, 30);
    assert_eq!(clip.timeline_end_frame, 90);
}

#[test]
fn cli_compile_writes_package_files() {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("compiled");
    let mut cmd = Command::cargo_bin("cw-xml").unwrap();
    cmd.args([
        "compile",
        "examples/footage-hybrid.xml",
        "--out",
        out.to_str().unwrap(),
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains("Wrote CW XML compile package"));

    assert!(out.join("edit-ir.json").is_file());
    assert!(out.join("render-plan.json").is_file());
    assert!(out.join("ffmpeg/plan.json").is_file());
    assert!(out.join("ffmpeg/render.sh").is_file());
    assert!(out.join("hyperframes/index.html").is_file());
    assert!(out.join("evidence/checks.json").is_file());
}

#[test]
fn write_compile_package_writes_json_and_backend_artifacts() {
    let xml = std::fs::read_to_string("examples/footage-hybrid.xml").unwrap();
    let package = compile_document(&parse_document(&xml).unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();

    write_compile_package(&package, tmp.path()).unwrap();

    let checks = std::fs::read_to_string(tmp.path().join("evidence/checks.json")).unwrap();
    assert!(checks.contains("\"ffmpeg_enabled\": true"));
    let html = std::fs::read_to_string(tmp.path().join("hyperframes/index.html")).unwrap();
    assert!(html.contains("data-composition-id=\"cw-xml-main\""));
}

#[test]
fn cwtest_spec_asserts_timeline_and_render_evidence() {
    let doc = parse_document(VALID_XML).unwrap();
    let spec = parse_test_spec(
        r#"
[timeline]
duration_frames = 120
sequences = 1
scenes = 1
shots = 1
layers = 1
animations = 1
transitions = 1

[render]
require_pass = true
min_size_bytes = 100
probed_duration_ms = 4000

[[shot]]
id = "title-reveal"
composition = "centered-title"
min_layers = 1

[[frame]]
at = "12f"
require_rendered = true
"#,
    )
    .unwrap();
    let report = run_cw_xml_tests(
        &doc,
        &spec,
        CwXmlTestEvidence {
            render_report: Some(serde_json::json!({
                "pass": true,
                "size_bytes": 1024,
                "probed_duration_ms": 4000
            })),
        },
    )
    .unwrap();
    assert!(report.ok, "{:?}", report.diagnostics);
    assert!(report.assertions.iter().any(|a| a.id == "render.pass"));
}

#[test]
fn cwtest_spec_asserts_asset_mix_and_story_music_evidence() {
    let xml = r#"
<cw-xml version="0.1" fps="30" resolution="1920x1080" aspect="16:9">
  <assets>
    <asset id="city-a" kind="video" src="fixtures/a.mp4" />
    <asset id="city-b" kind="video" src="fixtures/b.mp4" />
    <asset id="music-bed" kind="audio" src="data:audio/wav;base64,UklGRiQAAABXQVZFZm10IBAAAAABAAEAESsAACJWAAACABAAZGF0YQAAAAA=" />
  </assets>
  <analysis>
    <storyboard id="storyboard-main" src="fixtures/storyboard.json" />
    <beat-grid id="beat-grid-main" asset="music-bed" src="fixtures/beat-grid.json" />
    <transcript id="script-main" src="fixtures/script.json" />
  </analysis>
  <sequence id="main" duration="2s">
    <scene id="intro" duration="2s">
      <shot id="city" duration="2s">
        <clip id="city-a-cut" asset="city-a" duration="60f" in="0f" out="60f" />
      </shot>
    </scene>
  </sequence>
</cw-xml>
"#;
    let doc = parse_document(xml).unwrap();
    let spec = parse_test_spec(
        r#"
[assets]
total = 3
videos = 2
audio = 1

[[evidence]]
analysis = "storyboard-main"
kind = "storyboard"
required = true

[[evidence]]
analysis = "beat-grid-main"
kind = "beat-grid"
required = true

[[evidence]]
analysis = "script-main"
kind = "transcript"
required = true
"#,
    )
    .unwrap();
    let report = run_cw_xml_tests(
        &doc,
        &spec,
        CwXmlTestEvidence {
            render_report: Some(serde_json::json!({
                "analysis_evidence": [
                    { "id": "storyboard-main", "kind": "storyboard", "loaded": true },
                    { "id": "beat-grid-main", "kind": "beat-grid", "loaded": true },
                    { "id": "script-main", "kind": "transcript", "loaded": true }
                ]
            })),
        },
    )
    .unwrap();
    assert!(report.ok, "{:?}", report.diagnostics);
    assert!(report.assertions.iter().any(|a| a.id == "assets.videos"));
    assert!(report.assertions.iter().any(|a| a.id == "assets.audio"));
    assert!(report
        .assertions
        .iter()
        .any(|a| a.id == "evidence.beat-grid-main"));
}

#[test]
fn cwtest_spec_fails_missing_shot() {
    let doc = parse_document(VALID_XML).unwrap();
    let spec = parse_test_spec(
        r#"
[[shot]]
id = "missing"
"#,
    )
    .unwrap();
    let report = run_cw_xml_tests(&doc, &spec, CwXmlTestEvidence::default()).unwrap();
    assert!(!report.ok);
    assert!(report
        .diagnostics
        .diagnostics
        .iter()
        .any(|d| d.message.contains("expected shot `missing` to exist")));
}

#[test]
fn cwtest_spec_checks_render_map_boxes_and_analysis_evidence() {
    let xml = VALID_XML.replace(
        "<sequence id=\"main\"",
        r#"<analysis>
    <ocr id="ocr-main" src="analysis/ocr.json" />
  </analysis>
  <sequence id="main""#,
    );
    let doc = parse_document(&xml).unwrap();
    let spec = parse_test_spec(
        r#"
[[aspect]]
id = "landscape"
aspect = "16:9"
width = 640
height = 360

[[evidence]]
analysis = "ocr-main"
kind = "ocr"
required = true

[[box]]
at = "12f"
target = "headline"
required_visible = true
text_not_clipped = true
min_contrast = 4.5
safe_area = "title"
"#,
    )
    .unwrap();
    let report = run_cw_xml_tests(
        &doc,
        &spec,
        CwXmlTestEvidence {
            render_report: Some(serde_json::json!({
                "pass": true,
                "aspect": "16:9",
                "width": 640,
                "height": 360,
                "analysis_evidence": [
                    { "id": "ocr-main", "kind": "ocr", "loaded": true }
                ],
                "sampled_frames": [{
                    "frame": 12,
                    "render_map": {
                        "layers": [{
                            "id": "headline",
                            "kind": "text",
                            "visible": true,
                            "clipped": false,
                            "contrast": 7.0,
                            "box": { "x": 0.2, "y": 0.2, "w": 0.4, "h": 0.1 },
                            "safe_area_contains": { "title": true }
                        }]
                    }
                }]
            })),
        },
    )
    .unwrap();
    assert!(report.ok, "{:?}", report.diagnostics);
    assert!(report
        .assertions
        .iter()
        .any(|a| a.id == "box.12.headline.contrast"));
    assert!(report
        .assertions
        .iter()
        .any(|a| a.id == "evidence.ocr-main"));
}

#[test]
fn cwtest_pixel_score_failures_are_warnings() {
    let doc = parse_document(VALID_XML).unwrap();
    let spec = parse_test_spec(
        r#"
[[frame]]
at = "12f"
min_thirds = 0.9
"#,
    )
    .unwrap();
    let report = run_cw_xml_tests(
        &doc,
        &spec,
        CwXmlTestEvidence {
            render_report: Some(serde_json::json!({
                "pass": true,
                "frame_digests": [{
                    "frame": 12,
                    "scores": { "thirds": 0.1 }
                }]
            })),
        },
    )
    .unwrap();
    assert!(report.ok, "{:?}", report.diagnostics);
    assert_eq!(report.diagnostics.warning_count(), 1);
}

#[test]
fn cli_test_exits_zero_for_spec_with_render_report() {
    let tmp = tempfile::tempdir().unwrap();
    let xml_path = tmp.path().join("composition.xml");
    let spec_path = tmp.path().join("composition.cwtest.toml");
    let report_path = tmp.path().join("headless-render-report.json");
    std::fs::write(&xml_path, VALID_XML).unwrap();
    std::fs::write(
        &spec_path,
        "[timeline]\nduration_frames = 120\n[render]\nrequire_pass = true\n",
    )
    .unwrap();
    std::fs::write(&report_path, "{\"pass\":true}\n").unwrap();

    let mut cmd = Command::cargo_bin("cw-xml").unwrap();
    cmd.args([
        "test",
        xml_path.to_str().unwrap(),
        spec_path.to_str().unwrap(),
        "--render-report",
        report_path.to_str().unwrap(),
    ])
    .assert()
    .success()
    .stdout(predicate::str::contains("ok: render.pass"));
}
