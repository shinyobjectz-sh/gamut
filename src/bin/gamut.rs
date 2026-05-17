//! `gamut` — the canonical CLI for the gamut motion-graphics renderer.
//!
//! ```text
//! gamut render <comp.json> [-o out.mp4]
//! gamut verify <comp.json> [--deep]
//! gamut query  <comp.json> ...      (Phase 1+; currently a stub)
//! gamut shader ...                  (Phase 7+; currently a stub)
//! ```

use clap::{Parser, Subcommand};
use gamut::render_offline::{render_composition, Composition};
use gamut::verify::{verify, Level};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "gamut",
    version,
    about = "Gamut motion-graphics renderer — render, verify, query, and shade compositions.",
    long_about = None,
)]
struct Cli {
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
    /// Query rendered output (Phase 1+ — not yet implemented).
    Query {
        /// Path to the JSON composition file.
        comp: PathBuf,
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
    match cli.cmd {
        Cmd::Render { comp, out } => run_render(comp, out),
        Cmd::Verify { comp, deep } => run_verify(comp, deep),
        Cmd::Query { .. } => {
            eprintln!("gamut query: not yet implemented — tracked at wb-k85o (Phase 1).");
            ExitCode::from(3)
        }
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
