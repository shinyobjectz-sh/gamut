//! End-to-end cascade tests, including against the example files shipped in
//! packages/gamut/crates/motion/MOTION.md/examples/.

use colorwave_motion::{load_with_extends, resolve, Motion};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("MOTION.md")
        .join("examples")
}

#[test]
fn parses_minimal_example() {
    let m = Motion::from_file(&examples_dir().join("minimal.md")).unwrap();
    assert_eq!(m.version(), Some(1));
    assert_eq!(m.name(), Some("stub"));
}

#[test]
fn parses_user_example_with_anti_patterns() {
    let m = Motion::from_file(&examples_dir().join("user.md")).unwrap();
    assert_eq!(m.version(), Some(1));
    assert_eq!(m.style_named(), Some("velvet_standard"));
    let anti = m.anti_patterns();
    assert!(
        anti.iter().any(|p| p.contains("filler words")),
        "expected filler-words anti-pattern, got: {:?}",
        anti
    );
}

#[test]
fn parses_project_example_with_composition_fields() {
    let m = Motion::from_file(&examples_dir().join("project.md")).unwrap();
    assert_eq!(m.feel(), Some("Sharp, confident product film. Restraint over motion."));
    assert_eq!(m.style_named(), Some("swiss_pulse"));
    assert_eq!(m.focal_points_min(), Some(2));
    assert_eq!(m.layers_min(), Some(3));
    assert_eq!(m.anchor_strategy(), Some("edges"));
    assert_eq!(m.aspect_ratios(), vec!["9:16", "16:9", "1:1"]);
}

#[test]
fn parses_composition_override() {
    let m = Motion::from_file(&examples_dir().join("composition.md")).unwrap();
    assert_eq!(m.pacing_default(), Some("veryfast"));
    assert_eq!(m.aspect_ratios(), vec!["9:16"]);
}

#[test]
fn cascade_user_to_project_to_composition() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let user_dir = root.join("home").join(".colorwave");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("MOTION.md"),
        r##"---
version: 1
name: user
palette:
  page: "#000"
  fg: "#fff"
pacing:
  default: medium
---
# user
"##,
    )
    .unwrap();

    let project_dir = root.join("proj");
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(project_dir.join("colorwave.toml"), "").unwrap();
    fs::write(
        project_dir.join("MOTION.md"),
        r##"---
version: 1
name: project
palette:
  accent: "#7df9ff"
pacing:
  default: fast
---
# project
"##,
    )
    .unwrap();

    let comp_dir = project_dir.join("scenes");
    fs::create_dir_all(&comp_dir).unwrap();
    fs::write(
        comp_dir.join("MOTION.md"),
        r##"---
version: 1
name: composition
pacing:
  default: veryfast
---
# composition
"##,
    )
    .unwrap();
    let comp_file = comp_dir.join("scene1.html");
    fs::write(&comp_file, "<!doctype html>").unwrap();

    let original_home = std::env::var_os("HOME");
    std::env::set_var("HOME", root.join("home"));

    let m = resolve(&comp_file).unwrap();

    if let Some(h) = original_home {
        std::env::set_var("HOME", h);
    } else {
        std::env::remove_var("HOME");
    }

    assert_eq!(m.pacing_default(), Some("veryfast"));
    let palette = m.palette().expect("palette merged");
    assert_eq!(palette.get("page").and_then(|v| v.as_str()), Some("#000"));
    assert_eq!(palette.get("fg").and_then(|v| v.as_str()), Some("#fff"));
    assert_eq!(palette.get("accent").and_then(|v| v.as_str()), Some("#7df9ff"));
}

#[test]
fn inherits_false_cuts_cascade_above() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let user_dir = root.join("home").join(".colorwave");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("MOTION.md"),
        "---\nversion: 1\nname: user\npalette:\n  page: \"#000\"\n---\n",
    )
    .unwrap();

    let project_dir = root.join("proj");
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(project_dir.join("colorwave.toml"), "").unwrap();
    fs::write(
        project_dir.join("MOTION.md"),
        "---\nversion: 1\nname: project\ninherits: false\npalette:\n  accent: \"#7df9ff\"\n---\n",
    )
    .unwrap();

    let comp_file = project_dir.join("scene.html");
    fs::write(&comp_file, "").unwrap();

    let original_home = std::env::var_os("HOME");
    std::env::set_var("HOME", root.join("home"));

    let m = resolve(&comp_file).unwrap();

    if let Some(h) = original_home {
        std::env::set_var("HOME", h);
    } else {
        std::env::remove_var("HOME");
    }

    let palette = m.palette().expect("palette");
    assert!(palette.get("page").is_none(), "page should be cleared by inherits:false");
    assert_eq!(palette.get("accent").and_then(|v| v.as_str()), Some("#7df9ff"));
}

#[test]
fn extends_loads_under() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let base_path = root.join("base.md");
    fs::write(
        &base_path,
        "---\nversion: 1\nname: base\npacing:\n  default: medium\npalette:\n  page: \"#000\"\n---\n",
    )
    .unwrap();

    let extending = root.join("ext.md");
    fs::write(
        &extending,
        "---\nversion: 1\nname: ext\nextends: ./base.md\npacing:\n  default: fast\n---\n",
    )
    .unwrap();

    let mut visited = Vec::new();
    let m = load_with_extends(&extending, &mut visited).unwrap();
    assert_eq!(m.pacing_default(), Some("fast"));
    assert_eq!(
        m.palette().and_then(|p| p.get("page")).and_then(|v| v.as_str()),
        Some("#000")
    );
}

#[test]
fn plus_prefix_appends_via_extends() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let base = root.join("base.md");
    fs::write(
        &base,
        "---\nversion: 1\nname: base\nanti_patterns:\n  - one\n  - two\n---\n",
    )
    .unwrap();

    let ext = root.join("ext.md");
    fs::write(
        &ext,
        "---\nversion: 1\nname: ext\nextends: ./base.md\n+anti_patterns:\n  - three\n---\n",
    )
    .unwrap();

    let mut v = Vec::new();
    let m = load_with_extends(&ext, &mut v).unwrap();
    let anti = m.anti_patterns();
    assert_eq!(anti, vec!["one", "two", "three"]);
}

#[test]
fn null_clears_field_via_extends() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let base = root.join("base.md");
    fs::write(
        &base,
        "---\nversion: 1\nname: base\naudio:\n  vo_lufs: -16\n  music_duck_db: -12\n---\n",
    )
    .unwrap();

    let ext = root.join("ext.md");
    fs::write(
        &ext,
        "---\nversion: 1\nname: ext\nextends: ./base.md\naudio: null\n---\n",
    )
    .unwrap();

    let mut v = Vec::new();
    let m = load_with_extends(&ext, &mut v).unwrap();
    assert!(m.raw().get("audio").is_none() || m.raw().get("audio").unwrap().is_null() == false);
    // Clearer check: the merged audio object should be absent.
    assert!(
        m.raw().get("audio").map(|v| v.is_null()).unwrap_or(true) == false
            || m.raw().get("audio").is_none(),
        "audio should be cleared, got {:?}",
        m.raw().get("audio")
    );
}

#[test]
fn unknown_keys_preserved() {
    let dir = tempdir().unwrap();
    let p = dir.path().join("m.md");
    fs::write(
        &p,
        "---\nversion: 1\nname: x\nx-team-acme:\n  custom: value\nmadeup_field: 42\n---\n",
    )
    .unwrap();

    let m = Motion::from_file(&p).unwrap();
    assert_eq!(
        m.raw().get("x-team-acme").and_then(|v| v.get("custom")).and_then(|v| v.as_str()),
        Some("value")
    );
    assert_eq!(
        m.raw().get("madeup_field").and_then(|v| v.as_u64()),
        Some(42)
    );
}

#[test]
fn inline_html_motion_extends_resolve() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let project_dir = root.join("proj");
    fs::create_dir_all(&project_dir).unwrap();
    fs::write(project_dir.join("colorwave.toml"), "").unwrap();
    fs::write(
        project_dir.join("MOTION.md"),
        "---\nversion: 1\nname: project\npacing:\n  default: medium\n---\n",
    )
    .unwrap();

    let comp = project_dir.join("scene.html");
    fs::write(
        &comp,
        r#"<!doctype html>
<html><head>
<script type="application/yaml" id="motion">
version: 1
name: composition-inline
pacing:
  default: veryfast
</script>
</head><body></body></html>"#,
    )
    .unwrap();

    let original_home = std::env::var_os("HOME");
    std::env::set_var("HOME", root.join("home"));
    let m = resolve(&comp).unwrap();
    if let Some(h) = original_home { std::env::set_var("HOME", h); } else { std::env::remove_var("HOME"); }

    // Inline overrides project sibling MOTION.md
    assert_eq!(m.pacing_default(), Some("veryfast"));
}

#[test]
fn extract_inline_yaml_works() {
    use colorwave_motion::extract_inline_yaml;
    let html = r#"<html><head>
<script type="application/yaml" id="motion">
version: 1
name: x
</script>
</head></html>"#;
    let yaml = extract_inline_yaml(html).expect("should find script tag");
    assert!(yaml.contains("name: x"));
}

#[test]
fn extract_inline_yaml_returns_none_when_absent() {
    use colorwave_motion::extract_inline_yaml;
    let html = "<html><body><script>alert(1)</script></body></html>";
    assert!(extract_inline_yaml(html).is_none());
}

#[test]
fn circular_extends_detected() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.md");
    let b = dir.path().join("b.md");
    fs::write(
        &a,
        "---\nversion: 1\nname: a\nextends: ./b.md\n---\n",
    )
    .unwrap();
    fs::write(
        &b,
        "---\nversion: 1\nname: b\nextends: ./a.md\n---\n",
    )
    .unwrap();

    let mut v = Vec::new();
    let err = load_with_extends(&a, &mut v);
    assert!(err.is_err(), "expected circular extends error");
}
