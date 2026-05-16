//! `motion-md-lint <path> [<path>...]`
//!
//! Validates one or more MOTION.md files against the spec. Prints findings;
//! exits 0 on success, 1 if any file has errors. Warnings do not affect the
//! exit code.
//!
//! Rules:
//!   ERROR  missing `version` or `name`; version != 1; wrong type in a known
//!          field; missing front matter; unparseable YAML; circular extends.
//!   WARN   unknown top-level keys (preserved per spec, just flagged); style
//!          named not in the canonical list; transition default not in the
//!          canonical list; "drift" (style.named contradicts override eases).
//!
//! Run via `cargo run -p colorwave-motion --bin motion-md-lint -- <path>`.

use colorwave_motion::Motion;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const KNOWN_STYLES: &[&str] = &[
    "swiss_pulse",
    "velvet_standard",
    "deconstructed",
    "maximalist_type",
    "data_drift",
    "soft_signal",
    "folk_frequency",
    "shadow_cut",
    "custom",
];

const KNOWN_TRANSITIONS: &[&str] = &[
    "hard_cut",
    "cut_on_action",
    "match_cut",
    "dissolve",
    "j_cut",
    "l_cut",
    "hold",
    "whip_pan",
];

const KNOWN_TOP_LEVEL: &[&str] = &[
    "version",
    "name",
    "description",
    "extends",
    "inherits",
    "feel",
    "anti_patterns",
    "palette",
    "typography",
    "pacing",
    "motion",
    "style",
    "voiceover",
    "captions",
    "audio",
    "composition",
    "transitions",
    "overlays",
    "generation",
];

/// (path, error count, warning count)
struct Report {
    path: PathBuf,
    errors: Vec<String>,
    warnings: Vec<String>,
}

fn lint_file(path: &Path) -> Report {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    let m = match Motion::from_file(path) {
        Ok(m) => m,
        Err(e) => {
            errors.push(format!("parse: {e}"));
            return Report {
                path: path.to_path_buf(),
                errors,
                warnings,
            };
        }
    };

    // ---- ERRORS ----
    match m.version() {
        Some(1) => {}
        Some(v) => errors.push(format!(
            "version must be 1 (alpha), got {v}; bump major when stable"
        )),
        None => errors.push("missing required field: version".into()),
    }
    if m.name().is_none() {
        errors.push("missing required field: name".into());
    }

    // Type checks on known fields.
    let raw = m.raw();
    if let Some(v) = raw.get("feel") {
        if !v.is_string() {
            errors.push("feel must be a string".into());
        }
    }
    if let Some(v) = raw.get("anti_patterns") {
        if !v.is_array() {
            errors.push("anti_patterns must be an array of strings".into());
        }
    }
    if let Some(v) = raw.get("inherits") {
        if !v.is_boolean() {
            errors.push("inherits must be a boolean".into());
        }
    }

    // ---- WARNINGS ----
    if let Some(obj) = raw.as_object() {
        for key in obj.keys() {
            let k = key.as_str();
            if k.starts_with("x-") || k.starts_with('+') {
                continue;
            }
            if !KNOWN_TOP_LEVEL.contains(&k) {
                warnings.push(format!(
                    "unknown top-level key '{k}' (preserved; namespace under x-<tool> if intentional)"
                ));
            }
        }
    }

    if let Some(named) = m.style_named() {
        if !KNOWN_STYLES.contains(&named) {
            warnings.push(format!(
                "style.named='{named}' is not in visual-styles.md ({}); use 'custom' for project-only styles",
                KNOWN_STYLES.join(", ")
            ));
        }
    }

    if let Some(t) = m.transitions_default() {
        if !KNOWN_TRANSITIONS.contains(&t) {
            warnings.push(format!(
                "transitions.default='{t}' is not a recognized HyperFrames transition ({})",
                KNOWN_TRANSITIONS.join(", ")
            ));
        }
    }

    // Drift check: named-style ease conflict.
    if let (Some(named), Some(primary_ease)) = (
        m.style_named(),
        raw.get("motion")
            .and_then(|v| v.get("eases"))
            .and_then(|v| v.get("primary"))
            .and_then(|v| v.as_str()),
    ) {
        if let Some(expected) = expected_primary_ease(named) {
            if !ease_matches(primary_ease, expected) {
                warnings.push(format!(
                    "drift: style.named='{named}' suggests primary ease '{expected}', but motion.eases.primary='{primary_ease}'"
                ));
            }
        }
    }

    // pacing.default sanity
    if let Some(p) = raw
        .get("pacing")
        .and_then(|v| v.get("default"))
        .and_then(|v| v.as_str())
    {
        if !["slow", "medium", "fast", "veryfast"].contains(&p) {
            errors.push(format!(
                "pacing.default must be one of slow|medium|fast|veryfast, got '{p}'"
            ));
        }
    }

    // anchor_strategy sanity
    if let Some(a) = raw
        .get("composition")
        .and_then(|v| v.get("anchor_strategy"))
        .and_then(|v| v.as_str())
    {
        if !["edges", "center", "split", "asymmetric"].contains(&a) {
            warnings.push(format!(
                "composition.anchor_strategy='{a}' is non-canonical; expected edges|center|split|asymmetric"
            ));
        }
    }

    // voiceover.speed bounds
    if let Some(s) = raw
        .get("voiceover")
        .and_then(|v| v.get("speed"))
        .and_then(|v| v.as_f64())
    {
        if !(0.1..=4.0).contains(&s) {
            warnings.push(format!("voiceover.speed={s} is outside the typical 0.1..=4.0 range"));
        }
    }

    let _ = Value::Null; // keep the import live in case of future expansion

    Report {
        path: path.to_path_buf(),
        errors,
        warnings,
    }
}

fn expected_primary_ease(named: &str) -> Option<&'static str> {
    match named {
        "swiss_pulse" => Some("expo.out"),
        "velvet_standard" => Some("sine.inOut"),
        "deconstructed" => Some("back.out"),
        "maximalist_type" => Some("expo.out"),
        "data_drift" => Some("sine.inOut"),
        "soft_signal" => Some("sine.inOut"),
        "folk_frequency" => Some("back.out"),
        "shadow_cut" => Some("power3.out"),
        _ => None,
    }
}

/// Loose match: `expo.out` matches `expo.out`; `back.out(1.7)` matches `back.out`.
fn ease_matches(actual: &str, expected: &str) -> bool {
    actual == expected || actual.starts_with(&format!("{expected}("))
}

fn print_report(r: &Report) {
    if r.errors.is_empty() && r.warnings.is_empty() {
        println!("ok    {}", r.path.display());
        return;
    }
    println!("{}", r.path.display());
    for e in &r.errors {
        println!("  error: {e}");
    }
    for w in &r.warnings {
        println!("  warn:  {w}");
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: motion-md-lint <path> [<path>...]");
        return ExitCode::from(2);
    }

    let mut total_errors = 0usize;
    for arg in args {
        let path = PathBuf::from(arg);
        let report = lint_file(&path);
        total_errors += report.errors.len();
        print_report(&report);
    }

    if total_errors > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
