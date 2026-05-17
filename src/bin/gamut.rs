//! `gamut` — the canonical CLI for the gamut motion-graphics renderer.
//!
//! ```text
//! gamut render <comp.json> [-o out.mp4]
//! gamut verify <comp.json> [--deep]
//! gamut query  <comp.json> ...      (Phase 1+; currently a stub)
//! gamut shader ...                  (Phase 7+; currently a stub)
//! ```

use clap::{Parser, Subcommand};
use gamut::query::{
    bbox_of, in_safe_area, transform_inherits, visibility_of, FrameSnapshot, VisibilityVerdict,
};
use gamut::render_offline::{render_composition, Composition};
use gamut::verify::{verify, Level};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "gamut",
    version,
    about = "Gamut motion-graphics renderer — render, verify, query, and shade compositions.",
    long_about = None,
)]
struct Cli {
    /// Force the CPU Vello backend even if a GPU adapter is available.
    /// Default is to use GPU when present; CPU is the automatic fallback
    /// for headless / no-adapter environments.
    #[arg(long, global = true)]
    cpu: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Render a JSON composition to MP4 (+ sidecar WAV if audio cues are present).
    Render {
        /// Path to the JSON composition file.
        comp: PathBuf,
        /// Output MP4 path. Defaults to <comp-stem>.mp4 alongside the input.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Lint a composition. Without --deep, only structural checks run.
    Verify {
        /// Path to the JSON composition file.
        comp: PathBuf,
        /// Also render mid-frame of each scene + probe audio decode.
        #[arg(long)]
        deep: bool,
    },
    /// Query a composition at a given time. Scene-graph queries (Phase 1)
    /// answer from the resolved layout tree without touching pixels.
    Query {
        /// Path to the JSON composition file.
        comp: PathBuf,
        /// Time to query at. Forms accepted: `0.5s`, `frame:90`, `MM:SS`.
        /// Defaults to the midpoint of the composition.
        #[arg(long, default_value = "")]
        at: String,
        /// Get the bbox of an element. CSS-id selector (e.g. `#headline`).
        #[arg(long)]
        bbox: Option<String>,
        /// Get a structured visibility verdict for the element.
        #[arg(long)]
        visible: Option<String>,
        /// True when the element's bbox is inside the title-safe area.
        #[arg(long)]
        in_safe_area: Option<String>,
        /// Safe-area inset fraction (e.g. 0.1 for 10%). Defaults to 0.1.
        #[arg(long, default_value_t = 0.1, requires = "in_safe_area")]
        inset: f32,
        /// Check whether an element would inherit ancestor CSS transforms
        /// (catches the wb-b53k painter bug pattern).
        #[arg(long)]
        transform_inherits: Option<String>,
        /// Output the FrameSnapshot itself as JSON (debug aid for agents).
        #[arg(long)]
        snapshot: bool,
        /// Suppress text output; emit a single JSON object instead.
        #[arg(long, default_value_t = true)]
        json: bool,
    },
    /// Shader pipeline tools (Phase 7+ — not yet implemented).
    Shader {
        #[command(subcommand)]
        op: ShaderOp,
    },
}

#[derive(Subcommand)]
enum ShaderOp {
    /// Validate a WGSL shader file for use with `<gm-shader>` or transitions.
    Validate {
        /// Path to the WGSL source.
        path: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.cpu {
        gamut::render::force_cpu();
    }
    match cli.cmd {
        Cmd::Render { comp, out } => run_render(comp, out),
        Cmd::Verify { comp, deep } => run_verify(comp, deep),
        Cmd::Query {
            comp,
            at,
            bbox,
            visible,
            in_safe_area: safe_sel,
            inset,
            transform_inherits: xform_sel,
            snapshot,
            json: _json,
        } => run_query(comp, at, bbox, visible, safe_sel, inset, xform_sel, snapshot),
        Cmd::Shader { op: ShaderOp::Validate { .. } } => {
            eprintln!("gamut shader: not yet implemented — tracked at wb-so23 (Phase 7a).");
            ExitCode::from(3)
        }
    }
}

fn run_render(comp_path: PathBuf, out: Option<PathBuf>) -> ExitCode {
    let out_path = out.unwrap_or_else(|| comp_path.with_extension("mp4"));

    let (comp, root_dir) = match Composition::from_json_path(&comp_path) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("error loading {}: {e}", comp_path.display());
            return ExitCode::from(2);
        }
    };

    println!(
        "rendering {} → {} ({}×{} @{}fps, {} frames, {} scenes, {} audio cues)",
        comp_path.display(),
        out_path.display(),
        comp.width,
        comp.height,
        comp.fps,
        comp.duration_frames,
        comp.scenes.len(),
        comp.audio_cues.len(),
    );

    match render_composition(&comp, &root_dir, &out_path) {
        Ok(stats) => {
            let wav_bit = if stats.wav_bytes > 0 {
                format!(", {} bytes wav", stats.wav_bytes)
            } else {
                String::new()
            };
            println!(
                "done: {} frames, {} bytes mp4{}, {} ms",
                stats.video_frames, stats.mp4_bytes, wav_bit, stats.elapsed_ms,
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("render failed: {e}");
            ExitCode::from(2)
        }
    }
}

/// Parse a time string into seconds. Accepts `0.5s`, `frame:90`, `MM:SS`,
/// or a bare float (seconds). Empty string → caller picks a default.
fn parse_time(s: &str, fps: u32) -> Result<f32, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty time string".into());
    }
    if let Some(rest) = s.strip_prefix("frame:") {
        let f: u32 = rest
            .parse()
            .map_err(|e| format!("invalid frame index '{rest}': {e}"))?;
        return Ok(f as f32 / fps as f32);
    }
    if s.ends_with('s') {
        return s[..s.len() - 1]
            .parse::<f32>()
            .map_err(|e| format!("invalid seconds '{s}': {e}"));
    }
    if let Some((mm, ss)) = s.split_once(':') {
        let m: f32 = mm.parse().map_err(|e| format!("invalid minutes '{mm}': {e}"))?;
        let s2: f32 = ss.parse().map_err(|e| format!("invalid seconds '{ss}': {e}"))?;
        return Ok(m * 60.0 + s2);
    }
    s.parse::<f32>().map_err(|e| format!("invalid time '{s}': {e}"))
}

#[derive(Serialize)]
struct QueryOutput {
    comp: String,
    t_secs: f32,
    frame_index: u32,
    queries: Vec<QueryEntry>,
    summary: QuerySummary,
}

#[derive(Serialize)]
#[serde(tag = "q", rename_all = "snake_case")]
enum QueryEntry {
    Bbox {
        ok: bool,
        selector: String,
        bbox: Option<gamut::query::Rect>,
        exec_ms: u128,
    },
    Visible {
        ok: bool,
        selector: String,
        verdict: VisibilityVerdict,
        exec_ms: u128,
    },
    InSafeArea {
        ok: bool,
        selector: String,
        bbox: Option<gamut::query::Rect>,
        safe_area: gamut::query::Rect,
        inset: f32,
        exec_ms: u128,
    },
    TransformInherits {
        ok: bool,
        selector: String,
        affected_ancestors: Vec<usize>,
        exec_ms: u128,
    },
    Snapshot {
        node_count: usize,
        exec_ms: u128,
    },
}

#[derive(Serialize)]
struct QuerySummary {
    passed: usize,
    failed: usize,
    total_ms: u128,
}

#[allow(clippy::too_many_arguments)]
fn run_query(
    comp_path: PathBuf,
    at: String,
    bbox_sel: Option<String>,
    visible_sel: Option<String>,
    safe_sel: Option<String>,
    inset: f32,
    xform_sel: Option<String>,
    emit_snapshot: bool,
) -> ExitCode {
    let total_start = Instant::now();

    let (comp, root_dir) = match Composition::from_json_path(&comp_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error loading {}: {e}", comp_path.display());
            return ExitCode::from(3);
        }
    };

    // Default to the composition midpoint when no time is supplied.
    let t_secs = if at.is_empty() {
        (comp.duration_frames as f32 / comp.fps as f32) / 2.0
    } else {
        match parse_time(&at, comp.fps) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("invalid --at: {e}");
                return ExitCode::from(3);
            }
        }
    };

    if bbox_sel.is_none()
        && visible_sel.is_none()
        && safe_sel.is_none()
        && xform_sel.is_none()
        && !emit_snapshot
    {
        eprintln!(
            "no query ops provided. pass at least one of: --bbox / --visible / --in-safe-area \
             / --transform-inherits / --snapshot"
        );
        return ExitCode::from(3);
    }

    let snap = FrameSnapshot::at(&comp, &root_dir, t_secs);

    let mut entries: Vec<QueryEntry> = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;

    if let Some(sel) = bbox_sel.as_deref() {
        let t = Instant::now();
        let r = bbox_of(&snap, sel);
        let entry = QueryEntry::Bbox {
            ok: r.ok,
            selector: r.selector,
            bbox: r.bbox,
            exec_ms: t.elapsed().as_millis(),
        };
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(entry);
    }
    if let Some(sel) = visible_sel.as_deref() {
        let t = Instant::now();
        let verdict = visibility_of(&snap, sel);
        let ok = matches!(verdict, VisibilityVerdict::Visible);
        if ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::Visible {
            ok,
            selector: sel.to_string(),
            verdict,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(sel) = safe_sel.as_deref() {
        let t = Instant::now();
        let r = in_safe_area(&snap, sel, inset);
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::InSafeArea {
            ok: r.ok,
            selector: r.selector,
            bbox: r.bbox,
            safe_area: r.safe_area,
            inset: r.inset,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(sel) = xform_sel.as_deref() {
        let t = Instant::now();
        let r = transform_inherits(&snap, sel);
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::TransformInherits {
            ok: r.ok,
            selector: r.selector,
            affected_ancestors: r.affected_ancestors,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if emit_snapshot {
        let t = Instant::now();
        // Snapshot itself is the output — print it separately below.
        entries.push(QueryEntry::Snapshot {
            node_count: snap.nodes.len(),
            exec_ms: t.elapsed().as_millis(),
        });
    }

    let out = QueryOutput {
        comp: comp_path.display().to_string(),
        t_secs: snap.t_secs,
        frame_index: snap.frame_index,
        queries: entries,
        summary: QuerySummary {
            passed,
            failed,
            total_ms: total_start.elapsed().as_millis(),
        },
    };

    if emit_snapshot {
        // Emit the snapshot separately on stderr so callers wanting just it
        // can `2>snapshot.json`. Result stays on stdout.
        let snap_json = serde_json::to_string_pretty(&snap).expect("snapshot serialize");
        eprintln!("{snap_json}");
    }
    let result_json = serde_json::to_string_pretty(&out).expect("query result serialize");
    println!("{result_json}");

    if failed > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_verify(comp_path: PathBuf, deep: bool) -> ExitCode {
    let (comp, root_dir) = match Composition::from_json_path(&comp_path) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("error loading {}: {e}", comp_path.display());
            return ExitCode::from(3);
        }
    };

    let findings = verify(&comp, &root_dir, deep);
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for f in &findings {
        let prefix = match f.level {
            Level::Error => {
                errors += 1;
                "ERROR"
            }
            Level::Warning => {
                warnings += 1;
                "WARN "
            }
        };
        println!("{prefix}  [{}] {}", f.origin, f.message);
    }
    println!();
    if findings.is_empty() {
        println!("✓ clean: 0 errors, 0 warnings");
        ExitCode::SUCCESS
    } else if errors == 0 {
        println!("◐ {} warning(s), 0 errors", warnings);
        ExitCode::SUCCESS
    } else {
        println!("✗ {} error(s), {} warning(s)", errors, warnings);
        ExitCode::from(1)
    }
}
