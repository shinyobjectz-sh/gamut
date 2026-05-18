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
    banding, bbox_of, color_at, color_in, contrast, diff_videos, events_from_composition,
    in_safe_area, no_overlap, on_beat, text_visible, transform_inherits, visibility_of,
    DiffMetric, DiffOptions, FrameDiff, FramePixels, FrameSnapshot, OverlapPair, Rect,
    ScoredEvent, VisibilityVerdict,
};
use gamut::render_offline::{render_composition, Composition};
use gamut::verify::{verify, Level};
use serde::Serialize;
use std::path::{Path, PathBuf};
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
        /// Embed a signed C2PA content-credentials manifest in the output MP4.
        /// EU AI Act Article 50 enforcement (Aug 2026) requires this for any
        /// commercial AI-generated deliverable. Default OFF in v0; will flip
        /// to default ON closer to the deadline. Uses the bundled test cert
        /// unless --signing-key is provided.
        #[arg(long)]
        sign_c2pa: bool,
        /// Optional title for the C2PA CreativeWork assertion. Defaults to
        /// the composition file stem.
        #[arg(long, requires = "sign_c2pa")]
        title: Option<String>,
        /// Optional author for the C2PA CreativeWork assertion.
        #[arg(long, requires = "sign_c2pa")]
        author: Option<String>,
        /// Path to the backend cache root used to enumerate ingredients.
        /// Defaults to `.gamut-cache/` relative to the composition file.
        #[arg(long, requires = "sign_c2pa")]
        cache_root: Option<PathBuf>,
        /// PEM-encoded signing-cert chain (overrides the bundled test cert).
        /// Required for production signing per the EU AI Act deadline.
        #[arg(long, requires = "signing_key")]
        signing_cert: Option<PathBuf>,
        /// PEM-encoded private key matching `--signing-cert`.
        #[arg(long, requires = "signing_cert")]
        signing_key: Option<PathBuf>,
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
        /// Lint: detect any pair of text-bearing elements whose bboxes
        /// intersect (typical symptom of negative margins, absolute-position
        /// math errors, etc.). Excludes ancestor-descendant pairs.
        #[arg(long)]
        no_overlap: bool,
        /// Sample one pixel's color. Format: `x,y`.
        #[arg(long, value_name = "X,Y")]
        color_at: Option<String>,
        /// Check that an element's mean color is within ΔE of a target.
        /// Format: `<selector>=<hex>` (e.g. `#headline=#ffffff`).
        #[arg(long, value_name = "SEL=HEX")]
        color_in: Option<String>,
        /// CIEDE2000 max ΔE for `--color-in`. Default 5.
        #[arg(long, default_value_t = 5.0, requires = "color_in")]
        max_de: f32,
        /// WCAG contrast-ratio check on a selector vs its surround ring.
        #[arg(long)]
        contrast: Option<String>,
        /// Contrast threshold (default 4.5 = WCAG AA normal text).
        #[arg(long, default_value_t = 4.5, requires = "contrast")]
        contrast_threshold: f32,
        /// Banding-detection on a region. Format: `x,y,w,h`.
        #[arg(long, value_name = "X,Y,W,H")]
        banding: Option<String>,
        /// Detect onsets in an audio file and score every composition event
        /// (scene starts, motion start_at, audio cue starts) against the
        /// nearest onset. Argument is the audio file path.
        #[arg(long, value_name = "AUDIO")]
        on_beat: Option<PathBuf>,
        /// Tolerance in ms for `--on-beat` event-vs-onset alignment.
        /// Default 33ms (= one frame at 30fps).
        #[arg(long, default_value_t = 33, requires = "on_beat")]
        tolerance_ms: u32,
        /// OCR the rendered frame and check that `<text>` appears in the
        /// element's pixels. Use --in to crop to a selector for ~10x
        /// speedup. Tolerance is allowed Levenshtein edits.
        #[arg(long, value_name = "TEXT")]
        text_visible: Option<String>,
        /// Crop OCR to this selector's bbox.
        #[arg(long, value_name = "SELECTOR", requires = "text_visible")]
        text_in: Option<String>,
        /// Allowed Levenshtein edit distance for --text-visible. Default 2
        /// (tesseract on rendered text is usually ≤1 errors).
        #[arg(long, default_value_t = 2, requires = "text_visible")]
        text_tolerance: u32,
        /// Output the FrameSnapshot itself as JSON (debug aid for agents).
        #[arg(long)]
        snapshot: bool,
        /// Suppress text output; emit a single JSON object instead.
        #[arg(long, default_value_t = true)]
        json: bool,
        /// Enter NDJSON REPL mode — one command per stdin line, one response
        /// per stdout line, with FrameSnapshot/FramePixels caches keyed by
        /// frame index. Ignores all other --flags; commands come from stdin.
        #[arg(long, conflicts_with_all = ["bbox", "visible", "color_at", "text_visible"])]
        repl: bool,
    },
    /// Per-frame diff between two rendered MP4s. Pure-Rust pixelmatch or
    /// SSIM; reports per-frame entries + median/p95/worst-frame stats.
    Diff {
        /// First (baseline) MP4.
        a: PathBuf,
        /// Second (candidate) MP4.
        b: PathBuf,
        /// Metric: `pixelmatch` or `ssim`. Default ssim.
        #[arg(long, default_value = "ssim")]
        metric: String,
        /// Per-frame fail threshold. For pixelmatch this is the fraction
        /// of differing pixels; for ssim it's 1-mean_ssim. Default 0.05.
        #[arg(long, default_value_t = 0.05)]
        threshold: f32,
        /// Clip both frames to this region before diffing. Format: `x,y,w,h`.
        #[arg(long, value_name = "X,Y,W,H")]
        clip: Option<String>,
        /// Whole-video budget — fail if more than this fraction of frames
        /// fail. Default 0.0 (any failure fails the comparison).
        #[arg(long, default_value_t = 0.0)]
        max_diff_ratio: f32,
        /// Write the full per-frame JSON report to this path. Otherwise
        /// only the aggregate stats are printed.
        #[arg(long, value_name = "PATH")]
        report: Option<PathBuf>,
    },
    /// Shader pipeline tools (Phase 7+ — not yet implemented).
    Shader {
        #[command(subcommand)]
        op: ShaderOp,
    },
    /// Screenplay tools — parse a Fountain (.fountain) file into a
    /// structured AST that the storyboard/velocity proposers consume.
    Screenplay {
        #[command(subcommand)]
        op: ScreenplayOp,
    },
    /// Velocity-profile tools — propose a BPM curve from a screenplay,
    /// validate it against a music track's detected BPM, and render the
    /// curve as SVG. Per the screenplay-to-MP4 PRD §2.
    Velocity {
        #[command(subcommand)]
        op: VelocityOp,
    },
    /// Storyboard tools — plan a draft storyboard from a screenplay +
    /// velocity profile (no LLM; agent fills in via separate skill) and
    /// run structural verification gates. Per the PRD §5–6.
    Storyboard {
        #[command(subcommand)]
        op: StoryboardOp,
    },
    /// Per-cut continuity analysis: 180°-rule + motion-vector continuity
    /// + shot-type rhythm + scale-jump detection. Emits a structured
    /// report per cut.
    Continuity {
        #[command(subcommand)]
        op: ContinuityOp,
    },
    /// Transition tools — classify Fountain transitions against a
    /// velocity profile, filling in durations, whip-pan directions, and
    /// J/L-cut lead/trail times.
    Transitions {
        #[command(subcommand)]
        op: TransitionsOp,
    },
    /// Shot-generation backends — stock search, img2vid, txt2vid,
    /// ControlNet (per Phase 5 of the screenplay-to-MP4 epic). All
    /// adapters share `--dry-run` and `--max-cost` flags so the agent
    /// can preview spend before committing.
    Shot {
        #[command(subcommand)]
        op: ShotOp,
    },
    /// Dialogue / voice tools — TTS, voice conversion, transcription
    /// (per Phase 3+6 of the screenplay-to-MP4 epic).
    Dialogue {
        #[command(subcommand)]
        op: DialogueOp,
    },
    /// Word-level caption tools — alignment + HTML overlay generator
    /// for CapCut / Hormozi / minimal styles (wb-suvz).
    Captions {
        #[command(subcommand)]
        op: CaptionsOp,
    },
    /// Image processing — background removal, conditioning prep.
    Image {
        #[command(subcommand)]
        op: ImageOp,
    },
    /// Music generation — reference-conditioned. Default backend is
    /// `elevenlabs` (Merlin+Kobalt-licensed, commercial-safe). `udio`
    /// is wired as an alternative (partnership tier). The legacy
    /// `fal-musicgen` path is kept as DEPRECATED for experimentation
    /// only — its output is not commercial-safe.
    Music {
        #[command(subcommand)]
        op: MusicOp,
    },
    /// Ad-creative brief tools — parse and validate the 9-line brief
    /// (PRODUCT / AUDIENCE / INSIGHT / PROMISE / PROOF / TONE / MUSIC /
    /// CALL / RUNTIME) the gamut-director skill emits before screenplay
    /// generation.
    Brief {
        #[command(subcommand)]
        op: BriefOp,
    },
    /// LLM-as-creative-director — populates L-Storyboard shot
    /// attributes (subject / action / scene / camera / lens / lighting
    /// / style) for every shot via one LLM call. Replaces template
    /// prompt assembly. Per the May-2026 ComfyUI commercial-workflow
    /// audit, 9 of 15 production pipelines do this.
    Director {
        #[command(subcommand)]
        op: DirectorOp,
    },
    /// C2PA content-credentials operations: sign a finished MP4, verify a
    /// signed one. EU AI Act Article 50 enforcement begins Aug 2026.
    C2pa {
        #[command(subcommand)]
        op: C2paOp,
    },
}

/// C2PA subcommands. Sign attaches a signed manifest declaring AI-generation
/// provenance + ingredient list; Verify parses a signed MP4 and reports
/// validation state + ingredients + assertions.
#[derive(Subcommand)]
enum C2paOp {
    /// Sign an existing MP4 with a C2PA manifest built from a comp.json + the
    /// backend cache. Useful for retroactively signing files that were rendered
    /// before `gamut render --sign-c2pa` existed.
    Sign {
        /// Input MP4 path.
        input: PathBuf,
        /// Output MP4 path (signed).
        #[arg(short, long)]
        out: PathBuf,
        /// Composition JSON whose scenes + cache become the manifest's
        /// actions + ingredients.
        #[arg(long)]
        comp: PathBuf,
        /// CreativeWork title. Defaults to the composition file stem.
        #[arg(long)]
        title: Option<String>,
        /// CreativeWork author.
        #[arg(long)]
        author: Option<String>,
        /// Backend cache root for ingredient discovery.
        #[arg(long)]
        cache_root: Option<PathBuf>,
        /// Signing-cert chain PEM. Defaults to the bundled dev cert (untrusted
        /// signer; OK for development, fails C2PA trust UIs).
        #[arg(long, requires = "signing_key")]
        signing_cert: Option<PathBuf>,
        /// Private key PEM (paired with --signing-cert).
        #[arg(long, requires = "signing_cert")]
        signing_key: Option<PathBuf>,
    },
    /// Read a signed MP4 and report its C2PA manifest: validation state,
    /// claim generator, ingredient list, assertion labels.
    Verify {
        /// Signed MP4 to inspect.
        input: PathBuf,
        /// Emit the full manifest store JSON instead of the one-line summary.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum DirectorOp {
    /// Synthesize L-Storyboard `attributes` for every shot in a
    /// storyboard. Reads a brief (Markdown/plain text) and a
    /// storyboard JSON; sends one LLM call to `fal-ai/any-llm`
    /// (Gemini 2.5 Pro by default); merges returned attributes onto
    /// each shot; writes the populated storyboard.
    Synthesize {
        /// Path to the brief — Markdown, plain text, anything.
        brief: PathBuf,
        /// Path to the input storyboard JSON. Existing `attributes`
        /// blocks are overwritten.
        storyboard: PathBuf,
        /// Output path for the populated storyboard JSON.
        #[arg(short, long)]
        out: PathBuf,
        /// LLM choice: `gemini` (default, fal-ai/any-llm →
        /// google/gemini-2.5-pro) or `claude` (anthropic/claude-opus-4-7).
        #[arg(long, default_value = "gemini")]
        model: String,
        /// Optional style override applied to every shot (e.g.
        /// `"A24-flavored, 35mm grain, dusk palette"`).
        #[arg(long)]
        style_anchor: Option<String>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
        /// Cache root for the underlying FAL client.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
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

#[derive(Subcommand)]
enum ScreenplayOp {
    /// Parse a `.fountain` screenplay and emit JSON.
    Parse {
        /// Path to the Fountain source file.
        path: PathBuf,
        /// Pretty-print the emitted JSON. Default: compact.
        #[arg(long)]
        pretty: bool,
        /// Optional output path. Without it, JSON goes to stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum VelocityOp {
    /// Propose a velocity profile from a Fountain screenplay (heuristic,
    /// no LLM). Outputs the JSON profile to stdout or `-o <path>`.
    Propose {
        /// Path to the Fountain source file.
        screenplay: PathBuf,
        /// Optional output path. Without it, JSON goes to stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Validate a velocity profile against the detected BPM of a music
    /// track. Onsets within ±window-radius of each anchor are
    /// converted to BPM and compared.
    Validate {
        /// Path to the JSON velocity profile.
        profile: PathBuf,
        /// Path to the music file.
        #[arg(long, value_name = "AUDIO")]
        against: PathBuf,
        /// BPM delta allowed per anchor before it's flagged. Default 5.
        #[arg(long, default_value_t = 5.0)]
        tolerance: f32,
        /// Window radius in seconds around each anchor for onset
        /// counting. Default 2.0.
        #[arg(long, default_value_t = 2.0)]
        window: f32,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
        /// Frame rate for the sibling `cuts.edl` emitted alongside the
        /// validation report. Default 30.
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Suppress the sibling `cuts.edl` emission. Default is to
        /// write `<against>.cuts.edl` next to the audio file.
        #[arg(long)]
        no_emit_edl: bool,
    },
    /// Detect musical onsets in an audio file and emit them as cut
    /// markers in an EDL (Final Cut Pro 7 / Resolve compatible).
    OnsetsToEdl {
        /// Path to the music file.
        #[arg(long, value_name = "AUDIO")]
        music: PathBuf,
        /// Frame rate for the timecode column. Default 30.
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Output format. Only `edl` is implemented today; `fcpxml`
        /// and `premiere-marker-csv` are reserved for follow-ups.
        #[arg(long, default_value = "edl")]
        format: String,
        /// Output path. Without it, the EDL goes to stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Render the velocity profile as standalone SVG.
    RenderCurve {
        /// Path to the JSON velocity profile.
        profile: PathBuf,
        /// Optional validation report (output of `velocity validate`) to
        /// overlay detected BPM points + verdict.
        #[arg(long)]
        overlay: Option<PathBuf>,
        /// Optional output SVG path. Without it, SVG goes to stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum StoryboardOp {
    /// Plan a draft storyboard from a screenplay + velocity profile.
    Plan {
        /// Path to the Fountain source file.
        screenplay: PathBuf,
        /// Path to the velocity profile JSON.
        #[arg(long)]
        velocity: PathBuf,
        /// Target FPS for the eventual render. Default 30.
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Output resolution as `WxH`. Default `1920x1080`. Ignored
        /// when `--aspect` is set — the aspect derives a 720-pixel
        /// short edge (1280x720, 720x1280, 720x720, …).
        #[arg(long, default_value = "1920x1080")]
        resolution: String,
        /// Aspect ratio (`16:9`, `9:16`, `1:1`, `4:5`, `21:9`). When
        /// set, overrides `--resolution` with the aspect's default
        /// dimensions. Unset means "follow `--resolution` literally"
        /// for backwards compatibility.
        #[arg(long)]
        aspect: Option<String>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
        /// Optional output path. Without it, JSON goes to stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Optional pre-rendered music track. When provided, scene
        /// boundaries snap to detected onsets within ±0.3s.
        #[arg(long)]
        onsets: Option<PathBuf>,
        /// Disable onset snapping even when `--onsets` is given. Use
        /// when you want raw heuristic durations for comparison.
        #[arg(long)]
        no_snap: bool,
    },
    /// Run structural verification gates over a storyboard. Reports
    /// errors + warnings; exit code 1 when any error is found.
    Verify {
        /// Path to the storyboard JSON.
        storyboard: PathBuf,
        /// Emit the report as JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
    /// Four-panel hero-frame pre-gen (Curious Refuge "lock the look").
    /// Runs one Seedream / NB-Pro call with a composite prompt covering
    /// the spot's first 4 distinct shots, returns a single multi-panel
    /// image, and crops it into individual reference stills written next
    /// to a `panels.json` shot-id → panel-path manifest. Downstream
    /// `image scene-still` calls reference the matching panel via
    /// `--hero-panel-ref` so palette + lighting hold across the spot.
    #[command(name = "hero-panels")]
    HeroPanels {
        /// Path to the storyboard JSON.
        storyboard: PathBuf,
        /// Output directory for panel PNGs + `panels.json`. Created
        /// if missing.
        #[arg(short, long)]
        out: PathBuf,
        /// Backend identifier (short alias `seedream` / `nano-banana-pro`
        /// or fully qualified `fal-seedream-v45-edit` /
        /// `fal-nano-banana-pro-edit`). Default Seedream (~$0.04 / call).
        #[arg(long, default_value = "seedream")]
        backend: String,
        /// Comma-separated list of public HTTPS reference URLs (style /
        /// subject anchors). Pass the same refs you'd use on a per-shot
        /// scene-still — they lock identity alongside the layout prompt.
        #[arg(long, value_delimiter = ',')]
        refs: Vec<String>,
        /// Layout: `1x4` (horizontal strip, default) or `2x2` (grid).
        #[arg(long, default_value = "1x4")]
        layout: String,
        /// Image-size hint passed to the backend. Defaults to the layout
        /// hint (`landscape_16_9` for 1x4, `square_hd` for 2x2).
        #[arg(long)]
        image_size: Option<String>,
        /// Random seed.
        #[arg(long)]
        seed: Option<u64>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
}

#[derive(Subcommand)]
enum ContinuityOp {
    /// Analyze a storyboard's cuts for grammar violations.
    Check {
        /// Path to the storyboard JSON.
        storyboard: PathBuf,
        /// Emit the full report as JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum TransitionsOp {
    /// Classify transitions from a screenplay + velocity profile.
    Classify {
        /// Path to the Fountain source file.
        screenplay: PathBuf,
        /// Path to the velocity profile JSON.
        #[arg(long)]
        velocity: PathBuf,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
        /// Optional output path. Without it, JSON goes to stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum MusicOp {
    /// Generate music. Either supply `--prompt` + `--duration` directly,
    /// or supply `--velocity <profile.json> --style "<text>"` to derive
    /// a velocity-aware prompt automatically.
    Gen {
        /// Free-text prompt. Required unless `--velocity` is given.
        #[arg(long)]
        prompt: Option<String>,
        /// Path to a velocity profile JSON. If set, the prompt is
        /// derived from the profile + `--style` and duration matches
        /// the profile.
        #[arg(long)]
        velocity: Option<PathBuf>,
        /// Style descriptor used when deriving a prompt from
        /// `--velocity` (e.g. "cinematic ambient strings").
        #[arg(long, default_value = "cinematic")]
        style: String,
        /// Duration in seconds. Required unless `--velocity` is given.
        #[arg(long)]
        duration: Option<f32>,
        /// Target BPM (overrides the velocity profile's mean BPM when
        /// both are set).
        #[arg(long)]
        bpm: Option<f32>,
        /// Backend. `elevenlabs` (default, Merlin+Kobalt-licensed,
        /// commercial-safe), `udio` (alternative; partnership tier,
        /// live calls not yet wired), or `fal-musicgen` (DEPRECATED:
        /// training-data litigation pending — not commercial-safe).
        #[arg(long, default_value = "elevenlabs")]
        backend: String,
        /// Model variant override (e.g. `stereo-large`, `melody-large`).
        #[arg(long)]
        variant: Option<String>,
        /// Random seed for reproducibility.
        #[arg(long)]
        seed: Option<u64>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path. When set, the cached audio is
        /// copied here.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
}

#[derive(Subcommand)]
enum BriefOp {
    /// Parse a 9-line ad creative brief and report missing slots, parse
    /// errors, and lightweight content warnings. Pure parsing — no LLM
    /// calls, no network.
    Check {
        /// Path to the brief markdown file.
        path: PathBuf,
        /// Emit the parsed brief as JSON to stdout (after the OK line).
        #[arg(long)]
        json: bool,
        /// Pretty-print the JSON output.
        #[arg(long, requires = "json")]
        pretty: bool,
    },
}

#[derive(Subcommand)]
enum DialogueOp {
    /// Word-level caption alignment — run a VO audio file through an
    /// ASR backend (Fal Whisper with `chunk_level: "word"`) or the
    /// synthetic equal-pacing fallback. Emits a `WordTimestamp[]`
    /// JSON the `gamut captions overlay` verb consumes.
    Captions {
        /// Path or URL of the VO audio file. Local files are encoded
        /// as a `data:` URI; HTTPS URLs and existing `data:` URIs pass
        /// through.
        #[arg(long)]
        audio: String,
        /// The spoken line — used by the synthetic fallback (word
        /// split) and kept in the manifest for the ASR backend. Pass
        /// `""` to let the ASR transcribe-only path drive the output.
        #[arg(long, default_value = "")]
        text: String,
        /// Backend: `fal-whisper-words` (default) or `synthetic`.
        #[arg(long, default_value = "fal-whisper-words")]
        backend: String,
        /// Total VO duration in milliseconds — required for the
        /// synthetic fallback; ignored by `fal-whisper-words`.
        #[arg(long, default_value_t = 0)]
        duration_ms: u32,
        /// Optional style tag stored in the JSON so the overlay verb
        /// can default to the same style. One of
        /// `hormozi|capcut|minimal`.
        #[arg(long)]
        style: Option<String>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted for this call.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional output JSON path. Without `-o` the JSON prints to
        /// stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Text-to-speech across the `VoiceIdTts` cluster (ElevenLabs
    /// primary). Caches the result by request hash; identical requests
    /// return the cached MP3 with no re-billing.
    Tts {
        /// Text to synthesize.
        text: String,
        /// Voice id (provider-specific). Defaults to ElevenLabs
        /// "Rachel" — pass `--voice <id>` to override.
        #[arg(long, default_value = "21m00Tcm4TlvDq8ikWAM")]
        voice: String,
        /// Backend identifier. Currently only `elevenlabs`.
        #[arg(long, default_value = "elevenlabs")]
        backend: String,
        /// Model id override (provider-specific).
        #[arg(long)]
        model: Option<String>,
        /// Voice stability (0.0–1.0).
        #[arg(long)]
        stability: Option<f32>,
        /// Voice similarity boost (0.0–1.0).
        #[arg(long)]
        similarity: Option<f32>,
        /// Voice style exaggeration (0.0–1.0).
        #[arg(long)]
        style: Option<f32>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted for this call.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path. When set, the cached MP3 is
        /// copied here as a convenience.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
}

#[derive(Subcommand)]
enum CaptionsOp {
    /// Render a CapCut / Hormozi / minimal-style HTML overlay from a
    /// `captions.json` produced by `gamut dialogue captions`. The
    /// output HTML is self-contained — drop it into the
    /// workbook-video scene-overlay flow as-is.
    Overlay {
        /// Path to the captions JSON. Reads the schema emitted by
        /// `gamut dialogue captions` (the `result` block).
        #[arg(long)]
        r#in: PathBuf,
        /// Style preset. `hormozi` | `capcut` | `minimal`. When the
        /// captions JSON carries a `style` hint, this flag overrides it.
        #[arg(long, default_value = "hormozi")]
        style: String,
        /// Total animation duration in milliseconds. `0` uses the last
        /// word's `end_ms`.
        #[arg(long, default_value_t = 0)]
        duration: u32,
        /// Output canvas width in CSS pixels.
        #[arg(long, default_value_t = 1080)]
        width: u32,
        /// Output canvas height in CSS pixels.
        #[arg(long, default_value_t = 1920)]
        height: u32,
        /// Output HTML path.
        #[arg(short, long)]
        out: PathBuf,
    },
}

#[derive(Subcommand)]
enum ImageOp {
    /// Remove the background from an image. Returns a PNG with alpha.
    #[command(name = "bg-remove")]
    BgRemove {
        /// URL or local path to the source image.
        image: String,
        /// Backend identifier. Currently `fal-birefnet`.
        #[arg(long, default_value = "fal-birefnet")]
        backend: String,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Text-prompted segmentation — isolate the named subject from the
    /// image. Use this instead of `bg-remove` when the source photo has
    /// other people, watermarks, or cars that shouldn't be kept.
    Isolate {
        /// URL or local path to the source image. Must be a public URL
        /// or a local path readable by the CLI (data: URLs not supported
        /// for the source — pass `bg-remove` for that case).
        image: String,
        /// Text prompt naming what to keep (e.g. `"the car"`,
        /// `"the watch"`, `"the person on the left"`).
        #[arg(long)]
        prompt: String,
        /// Backend. Currently `fal-evf-sam`.
        #[arg(long, default_value = "fal-evf-sam")]
        backend: String,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Reference-conditioned scene-aware still — multi-image input
    /// (1-10 reference photos of the product) plus a scene prompt,
    /// returns a fresh still with the product generated *into* the
    /// scene's lighting, angle, and perspective. Replaces the
    /// cutout-composite step of Path B (`Composite`) with no edge
    /// seams. Backed by Fal Seedream 4.5 edit (~$0.04/image).
    #[command(name = "scene-still")]
    SceneStill {
        /// Comma-separated list of public HTTPS URLs of reference
        /// photos. Up to 10 for Seedream (default), up to 14 for
        /// `nano-banana-pro`. Local paths are not yet accepted here —
        /// upload + signing UX ships separately (wb-m9qe).
        #[arg(long, value_delimiter = ',')]
        refs: Vec<String>,
        /// Optional hero-panel reference URL prepended to `--refs`.
        /// Used after `gamut storyboard hero-panels` runs to lock
        /// palette + lighting across per-shot stills. The hero panel
        /// must be at a fetchable URL (same constraint as `--refs`).
        #[arg(long)]
        hero_panel_ref: Option<String>,
        /// Scene prompt — describe environment, lighting, framing.
        #[arg(long)]
        prompt: String,
        /// Backend identifier. Accepts short aliases (`seedream`,
        /// `nano-banana-pro`) or fully qualified provider ids
        /// (`fal-seedream-v45-edit`, `fal-nano-banana-pro-edit`).
        /// Default is Seedream (~$0.04/img, up to 10 refs).
        /// Use `nano-banana-pro` for hero shots (~$0.24/img, up to
        /// 14 refs, 4K).
        #[arg(long, default_value = "seedream")]
        backend: String,
        /// Image-size hint (`landscape_16_9`, `square_hd`, `portrait_4_3`).
        #[arg(long, default_value = "landscape_16_9")]
        image_size: String,
        /// Random seed.
        #[arg(long)]
        seed: Option<u64>,
        /// Number of variants to roll per shot (1-8). Default 1. When
        /// >1, runs N gens in parallel with `seed = base + i` and picks
        /// the winner per `--select`.
        #[arg(long, default_value_t = 1)]
        variants: u32,
        /// Variant selection policy. `max-vlm` (default) grades each
        /// variant with `verify-shot`; `pairwise-tournament` runs a
        /// VISTA-style single-elimination bracket with multi-dim VLM
        /// critique (~$0.01 per pair); `first` / `cheapest` / `user`
        /// for debug + interactive flows.
        #[arg(long, default_value = "max-vlm")]
        select: String,
        /// Comma-separated VLM verification criteria for `--select
        /// max-vlm` (also used as brief context for
        /// `pairwise-tournament`). When empty, a sensible default set
        /// is used (subject identity, no baked text, no extra limbs,
        /// in focus).
        #[arg(long, value_delimiter = ',')]
        criteria: Vec<String>,
        /// Aggregate USD ceiling across all N variants. When set,
        /// blocks the call if `N × per-variant > ceiling`. Independent
        /// of `--max-cost` (which still applies per call).
        #[arg(long)]
        max_variants_cost: Option<f32>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path for the rendered still.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Negative-space scorer — rank grid cells by how clean they are
    /// for a text overlay (low edge density + low brightness variance).
    /// Pure-local Sobel + statistics; no backend call. Each cell ships
    /// a suggested text color and required scrim opacity for WCAG AA.
    #[command(name = "negative-space")]
    NegativeSpace {
        /// Path to the source PNG/JPG.
        image: PathBuf,
        /// Grid rows. Default 3.
        #[arg(long, default_value_t = 3)]
        rows: u32,
        /// Grid columns. Default 3.
        #[arg(long, default_value_t = 3)]
        cols: u32,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Heuristic saliency map. Center-bias × edge-density per cell —
    /// not a trained model. Returns a `rows × cols` heatmap plus
    /// top-N attractor cells. Use the complement of these cells when
    /// placing text overlays.
    Saliency {
        /// Path to the source PNG/JPG.
        image: PathBuf,
        /// Grid rows. Default 9.
        #[arg(long, default_value_t = 9)]
        rows: u32,
        /// Grid columns. Default 9.
        #[arg(long, default_value_t = 9)]
        cols: u32,
        /// Number of attractor cells to return. Default 3.
        #[arg(long, default_value_t = 3)]
        top_n: usize,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// OCR the source image to detect baked-in text. Routes to a
    /// hosted provider (`roboflow-doctr`, default when `ROBOFLOW_API_KEY`
    /// is set) or the local stub (`rapidocr-local`, returns
    /// `Unimplemented` until a local ONNX OCR is wired).
    Ocr {
        /// URL or local path to the source PNG/JPG. Local paths are
        /// converted to `data:` URLs for the hosted backend; the local
        /// adapter accepts a path directly.
        image: String,
        /// Backend identifier. `roboflow-doctr` hits Roboflow's hosted
        /// doctr/ocr endpoint; `rapidocr-local` is a stub for an
        /// in-process ONNX OCR (not yet wired).
        #[arg(long)]
        backend: Option<String>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted on a live call.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// WCAG contrast check for a candidate text region. Computes the
    /// mean luminance under the region, the WCAG ratio against the
    /// given text color, and (when below threshold) a scrim opacity
    /// that would lift it above the threshold.
    Contrast {
        /// Path to the source PNG/JPG.
        image: PathBuf,
        /// Region as `X,Y,W,H` in pixel coords.
        #[arg(long)]
        region: String,
        /// Text color as `#RGB` or `#RRGGBB`.
        #[arg(long)]
        text_color: String,
        /// WCAG threshold. Default 4.5 (AA for normal text).
        #[arg(long, default_value_t = 4.5)]
        threshold: f32,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Identity-similarity gate — verify that a generated still still
    /// shows the same subject as the master reference. Runs after
    /// every `scene-still` gen to catch drift (different car make,
    /// different watch face). Score is cosine similarity in
    /// embedding space; `--threshold` controls the pass/fail line.
    #[command(name = "identity-check")]
    IdentityCheck {
        /// URL or local path to the master reference image.
        #[arg(long)]
        reference: String,
        /// URL or local path to the candidate (generated) image.
        #[arg(long)]
        candidate: String,
        /// Pass threshold in `[0.0, 1.0]`. Default 0.85 — tuned for
        /// CLIP ViT-L/14 (products surviving the gen typically score
        /// 0.85+; drift falls to 0.60-0.75).
        #[arg(long, default_value_t = 0.85)]
        threshold: f32,
        /// Backend identifier. `roboflow-clip` (live, ViT-L/14, ~$0.001/check)
        /// or `fal-clip-similarity` (stub — returns Unimplemented in live mode
        /// until Fal publishes a CLIP endpoint).
        #[arg(long, default_value = "roboflow-clip")]
        backend: String,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Pure-local composite: overlay an isolated foreground (with
    /// alpha) on a background image, producing an RGBA PNG. No backend
    /// call. Used as Step 3 of Path B: isolated subject + env plate
    /// → composited frame, which then feeds into `gamut shot img2vid`.
    Composite {
        /// Foreground image (the isolated subject with alpha channel).
        #[arg(long)]
        foreground: PathBuf,
        /// Background image (the environment plate).
        #[arg(long)]
        background: PathBuf,
        /// Output PNG path.
        #[arg(short, long)]
        out: PathBuf,
        /// Foreground scale relative to background height (0.0–1.0).
        /// Default 0.7 (subject fills 70% of frame height).
        #[arg(long, default_value_t = 0.7)]
        scale: f32,
        /// Vertical offset of the foreground's center as a fraction of
        /// bg height. Default 0.55 (slightly below center for cars).
        #[arg(long, default_value_t = 0.55)]
        y_offset: f32,
    },
    /// Pre-render verification gate — feed an image to a vision-language
    /// model and grade it against a list of yes/no criteria from the
    /// brief (subject identity, bystanders, baked-in watermarks). Used
    /// before paid render+mux so the agent doesn't ship a broken
    /// commercial. Backed by Fal `any-llm/vision` router (~$0.01/call).
    #[command(name = "verify-shot")]
    VerifyShot {
        /// URL or local path to the image to grade. Local paths are
        /// converted to `data:` URLs via the shared helper.
        image: String,
        /// One criterion. Repeat the flag for multiple. Phrase each as
        /// a positive claim: `--criteria "subject is a green Porsche"`.
        #[arg(long = "criteria")]
        criteria: Vec<String>,
        /// Backend identifier. Currently `fal-vision-verify`.
        #[arg(long, default_value = "fal-vision-verify")]
        backend: String,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
}

#[derive(Subcommand)]
enum ShotOp {
    /// Text-to-video generation across the `Txt2VidGen` cluster
    /// (Fal Wan-T2V primary). Cached by request hash so identical
    /// re-requests skip the API and return the same clip.
    #[command(name = "txt2vid")]
    Txt2Vid {
        /// Generation prompt.
        prompt: String,
        /// Backend identifier. Currently `fal-wan-t2v`.
        #[arg(long, default_value = "fal-wan-t2v")]
        backend: String,
        /// Desired clip duration in seconds. Models clamp to their
        /// max length — Wan-T2V typically returns ~5s.
        #[arg(long, default_value_t = 5.0)]
        duration: f32,
        /// Aspect ratio (`16:9`, `9:16`, `1:1`).
        #[arg(long, default_value = "16:9")]
        aspect: String,
        /// Negative prompt (things to avoid). Merged with the canonical
        /// default negatives (wb-ynn0) unless `--no-default-negatives`
        /// is set.
        #[arg(long)]
        negative: Option<String>,
        /// Skip the canonical default negative prompt that's normally
        /// appended to every gen call (wb-ynn0). Use for adversarial
        /// experiments only — the default reduces unusable outputs by
        /// ~30% per Artlist's documented number.
        #[arg(long)]
        no_default_negatives: bool,
        /// Random seed for reproducibility.
        #[arg(long)]
        seed: Option<u64>,
        /// Number of variants to roll (1-8). Default 1. Variant winner
        /// for clips is picked by `--select first` or `cheapest`;
        /// `max-vlm` falls back to `first` since clip-frame VLM grading
        /// is not wired in this pass.
        #[arg(long, default_value_t = 1)]
        variants: u32,
        /// Variant selection policy. `max-vlm` (clip → falls back to
        /// `first`), `first`, `cheapest`, `user`.
        #[arg(long, default_value = "max-vlm")]
        select: String,
        /// Aggregate USD ceiling across all N variants.
        #[arg(long)]
        max_variants_cost: Option<f32>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted. Default 0.0 — refuses paid
        /// requests until raised.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path. When set, the cached MP4 is
        /// copied here.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Image-to-video — animate a still via a motion prompt
    /// (`Img2VidGen` cluster, Fal Wan-i2v primary). When `--last-frame`
    /// is set, dual-keyframe-capable backends (Kling O1) anchor the
    /// final frame too — the inter-shot frame-chaining lever (wb-6msu).
    #[command(name = "img2vid")]
    Img2Vid {
        /// URL or local path to the source still. Treated as the first
        /// frame when `--last-frame` is also set. With `--first-frame`,
        /// pass the prompt here positionally — the handler resolves
        /// either invocation shape.
        ///
        /// Legacy:  `img2vid IMAGE PROMPT`
        /// Chained: `img2vid PROMPT --first-frame X --last-frame Y`
        #[arg(value_name = "IMAGE_OR_PROMPT")]
        image: String,
        /// Motion prompt (what the still should *do*). Required in
        /// legacy form; omit when using `--first-frame` (the first
        /// positional then carries the prompt).
        #[arg(value_name = "PROMPT")]
        prompt: Option<String>,
        /// Alias for the positional `IMAGE` argument — same semantics,
        /// reads better when paired with `--last-frame`. When set, the
        /// positional collapses onto PROMPT.
        #[arg(long, value_name = "URL_OR_PATH")]
        first_frame: Option<String>,
        /// Last-frame keyframe for dual-keyframe i2v backends (Kling O1
        /// `end_image_url`). Use with `fal-kling-o1` to chain shot N's
        /// final frame into shot N+1's opening. Backends that don't
        /// support it ignore the field.
        #[arg(long, value_name = "URL_OR_PATH")]
        last_frame: Option<String>,
        /// Backend identifier. `fal-wan-i2v` (default, single-image) or
        /// `fal-kling-o1` (dual-keyframe, frame-chaining).
        #[arg(long, default_value = "fal-wan-i2v")]
        backend: String,
        /// Desired clip duration in seconds (provider may clamp).
        #[arg(long, default_value_t = 5.0)]
        duration: f32,
        /// Aspect ratio.
        #[arg(long, default_value = "16:9")]
        aspect: String,
        /// Negative prompt. Merged with the canonical default negatives
        /// (wb-ynn0) unless `--no-default-negatives` is set.
        #[arg(long)]
        negative: Option<String>,
        /// Skip the canonical default negative prompt that's normally
        /// appended to every gen call (wb-ynn0).
        #[arg(long)]
        no_default_negatives: bool,
        /// Random seed.
        #[arg(long)]
        seed: Option<u64>,
        /// Number of variants to roll (1-8). Default 1.
        #[arg(long, default_value_t = 1)]
        variants: u32,
        /// Variant selection policy. `max-vlm` (clip → falls back to
        /// `first`), `first`, `cheapest`, `user`.
        #[arg(long, default_value = "max-vlm")]
        select: String,
        /// Aggregate USD ceiling across all N variants.
        #[arg(long)]
        max_variants_cost: Option<f32>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path for the rendered MP4.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Text-to-image generation (`Txt2Img` cluster, Fal Flux Schnell).
    /// Used for environment plates in Path B — the backdrop the
    /// isolated subject gets composited over.
    Still {
        /// Generation prompt. Be specific about composition + lighting.
        prompt: String,
        /// Backend. Currently `fal-flux-schnell`.
        #[arg(long, default_value = "fal-flux-schnell")]
        backend: String,
        /// Image-size hint (`landscape_16_9`, `square_hd`, `portrait_4_3`).
        #[arg(long, default_value = "landscape_16_9")]
        image_size: String,
        /// Random seed.
        #[arg(long)]
        seed: Option<u64>,
        /// Number of variants to roll (1-8). Default 1.
        #[arg(long, default_value_t = 1)]
        variants: u32,
        /// Variant selection policy. `max-vlm` (default), `first`,
        /// `cheapest`, `user`.
        #[arg(long, default_value = "max-vlm")]
        select: String,
        /// Comma-separated VLM verification criteria for `max-vlm`.
        #[arg(long, value_delimiter = ',')]
        criteria: Vec<String>,
        /// Aggregate USD ceiling across all N variants.
        #[arg(long)]
        max_variants_cost: Option<f32>,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path for the JPG.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Surgical instruction-edit — preserve everything the model isn't
    /// asked to touch, rewrite just the offending element. Use when
    /// `verify-shot` flags one specific failure ("badge wrong color",
    /// "BUY NWO misspelling") instead of re-rolling the whole frame.
    /// Backed by Fal Flux Pro Kontext Max (~$0.04-0.08/call). The
    /// `--region` flag bakes a coarse location hint into the instruction
    /// text (Kontext Max is instruction-only — masks are accepted on
    /// the wire but currently ignored).
    Fix {
        /// URL or local path to the source image. Local paths are
        /// converted to `data:` URLs via the shared helper.
        #[arg(long)]
        input: String,
        /// The edit instruction. End with "leave everything else
        /// unchanged" — that phrase is load-bearing.
        #[arg(long)]
        instruction: String,
        /// Optional region as `X,Y,W,H` in pixel coords. When set, a
        /// location hint ("in the upper-right region of the image") is
        /// appended to the instruction. The source's dimensions are
        /// auto-detected when `--input` is a local path; pass
        /// `--image-w` / `--image-h` for remote URLs.
        #[arg(long, value_name = "X,Y,W,H")]
        region: Option<String>,
        /// Source image width (only needed when `--region` is given and
        /// `--input` is a remote URL).
        #[arg(long)]
        image_w: Option<u32>,
        /// Source image height (only needed when `--region` is given and
        /// `--input` is a remote URL).
        #[arg(long)]
        image_h: Option<u32>,
        /// Guidance scale (>= 1.0). Kontext default is provider-side.
        #[arg(long)]
        guidance: Option<f32>,
        /// Inference steps (<= 50).
        #[arg(long)]
        steps: Option<u32>,
        /// Random seed.
        #[arg(long)]
        seed: Option<u64>,
        /// Backend. Currently `fal-flux-kontext-max`.
        #[arg(long, default_value = "fal-flux-kontext-max")]
        backend: String,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path for the edited image.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Chain surgical edits from a `verify-shot` report. Reads the
    /// JSON, picks every `Fail` finding, converts each to a Kontext
    /// instruction, applies them sequentially (output of N feeds the
    /// input of N+1), and reports the per-step path + final image.
    /// Does NOT re-run verify at the end — that's a separate call so
    /// it can use a different backend/criteria set.
    #[command(name = "fix-from-verify")]
    FixFromVerify {
        /// URL or local path to the source image.
        #[arg(long)]
        input: String,
        /// Path to the JSON report produced by `gamut image verify-shot`.
        #[arg(long = "verify-report")]
        verify_report: PathBuf,
        /// Backend. Currently `fal-flux-kontext-max`.
        #[arg(long, default_value = "fal-flux-kontext-max")]
        backend: String,
        /// Emit the planned edit chain without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend (covers all chained edits combined).
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination for the final image.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Stock-footage search across cluster providers (Pexels primary,
    /// Pond5 fallback).
    Search {
        /// Search query.
        query: String,
        /// Backend identifier (`pexels` or `pond5`). Default `pexels`.
        #[arg(long, default_value = "pexels")]
        backend: String,
        /// Filter by orientation.
        #[arg(long, value_name = "landscape|portrait|square")]
        orientation: Option<String>,
        /// Minimum clip duration in seconds.
        #[arg(long, value_name = "SECS")]
        min_duration: Option<u32>,
        /// Maximum clip duration in seconds.
        #[arg(long, value_name = "SECS")]
        max_duration: Option<u32>,
        /// Items per page (clamped to provider's max).
        #[arg(long, default_value_t = 15)]
        per_page: u32,
        /// 1-based page index.
        #[arg(long, default_value_t = 1)]
        page: u32,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend permitted. Default 0.0 — refuses any paid
        /// request. Pexels is free; this only matters for paid clusters.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root. Manifests + (future) downloaded assets land here.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Face-crop refine paste-back — the HelloRob template for making
    /// human faces stop looking plastic. Detects the face, crops it
    /// with padding, runs it through low-denoise img2img (0.15-0.25),
    /// dilates + blurs a face-shaped mask, and alpha-composites the
    /// refined crop back onto the original. ComfyUI workflow audit
    /// flagged this as the single most-cited heavyweight quality
    /// pattern. ~$0.04 per face on the default backends.
    ///
    /// Skips silently (emits the input unchanged) when no face is
    /// detected at or above `--min-confidence`.
    #[command(name = "refine-face")]
    RefineFace {
        /// URL or local path to the source image. Local paths are
        /// converted to `data:` URLs via the shared helper (refine
        /// pass) but the face detector requires an `https://` URL,
        /// so local-path callers are routed through a public upload
        /// in a follow-up (wb-f2ul/B3.next). Today, pass a URL.
        #[arg(value_name = "INPUT")]
        input: String,
        /// Face-detector backend.
        #[arg(long, default_value = "roboflow-face-detection-mik1i")]
        detector: String,
        /// Refine-pass backend.
        #[arg(long, default_value = "fal-flux-dev-img2img")]
        refiner: String,
        /// Denoise strength for the refine pass (0.15-0.25 keeps
        /// identity; higher starts to re-roll the face).
        #[arg(long, default_value_t = 0.2)]
        refine_strength: f32,
        /// Refine-pass prompt — describes the source content. Default
        /// is the HelloRob-style portrait clause.
        #[arg(
            long,
            default_value = "portrait of a person, detailed skin texture, natural lighting, photorealistic"
        )]
        refine_prompt: String,
        /// Padding fraction added to each side of the detected face
        /// before refining (so the model sees a little surrounding
        /// context). `0.15` = 15% on each side.
        #[arg(long, default_value_t = 0.15)]
        pad: f32,
        /// Mask-grow radius in pixels (dilates the face-shaped alpha
        /// before blurring).
        #[arg(long, default_value_t = 10)]
        mask_grow: u32,
        /// Mask blur sigma in pixels (Gaussian σ of the soft fade).
        #[arg(long, default_value_t = 6.0)]
        mask_blur: f32,
        /// Minimum face-detection confidence — faces scoring below
        /// this are ignored.
        #[arg(long, default_value_t = 0.5)]
        min_confidence: f32,
        /// Random seed for the refine pass.
        #[arg(long)]
        seed: Option<u64>,
        /// Emit the planned pipeline without hitting any API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend (covers detect + every per-face refine).
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Output path for the composited PNG. Required when not a
        /// dry-run.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Final-pass upscale — the single largest perceived-quality lever
    /// in the production pipeline (ComfyUI workflow audit, 6/15
    /// surveyed workflows include one). Routes by input extension:
    /// images go through SUPIR, video through Topaz video-upscale.
    Upscale {
        /// Source asset — local path or URL. `.png`/`.jpg`/`.webp`
        /// route to SUPIR; `.mp4`/`.mov`/`.webm` route to Topaz video.
        #[arg(value_name = "INPUT")]
        input: String,
        /// Adapter to use. `auto` (default) picks by input extension.
        /// `seedvr2-7b` is an alias for the Fal Topaz video-upscale
        /// path (SeedVR2 is not currently hosted on Fal — tracked in
        /// follow-up).
        #[arg(long, default_value = "auto", value_name = "seedvr2-7b|supir|auto")]
        model: String,
        /// Target spec — `2x`, `4x`, `1080p`, `4k`. Default `2x`.
        #[arg(long, default_value = "2x")]
        target: String,
        /// Emit the request spec without hitting the API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend.
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Optional destination path for the upscaled output.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
    /// Drop a product into a scene with lighting integration. Wraps
    /// the three-step Insert-Anything pattern the wb-j1ef.2 spike
    /// validated: local horizontal concat of `<product>` + `<scene>`,
    /// a single Fal Kontext Max call with the spike's load-bearing
    /// instruction, then a Roboflow-CLIP identity-similarity gate
    /// against the original product (Kontext tends to lightly repaint
    /// the subject).
    ///
    /// Cost band: ~$0.08 per call (Kontext only; concat + identity
    /// check are free / cheap). Latency band: ~12s wall.
    ///
    /// Use this verb when the goal is "place my product in this
    /// environment with believable light + shadow." When pixel-
    /// identical subject preservation matters, use `image composite`
    /// against a pre-removed background instead.
    #[command(name = "insert-into-scene")]
    InsertIntoScene {
        /// Product source — local path or URL. Becomes the LEFT half
        /// of the concat input. Alpha is composited onto white before
        /// concat so Kontext doesn't see a transparent hole.
        #[arg(long)]
        product: String,
        /// Scene source — local path or URL. Becomes the RIGHT half
        /// of the concat input. The instruction tells Kontext to
        /// leave this half's composition unchanged.
        #[arg(long)]
        scene: String,
        /// Threshold for the post-Kontext identity-similarity gate
        /// (cosine sim, 0..1). The spike noted subtle case-shape +
        /// dial-repaint drift on a wristwatch; `0.70` is the
        /// conservative default that catches that while passing
        /// faithful renders.
        #[arg(long, default_value_t = 0.70)]
        threshold: f32,
        /// Re-roll up to N times (cap 3) with bumped seeds when the
        /// identity gate fails. Without this flag, drift is reported
        /// as a warning and the result is returned anyway — the
        /// spike's stance: production-safe behavior is opt-in.
        #[arg(long)]
        strict_identity: bool,
        /// Optional random seed for the initial Kontext call. Re-rolls
        /// (with `--strict-identity`) bump from here.
        #[arg(long)]
        seed: Option<u64>,
        /// Backend for the merge step. Currently `fal-flux-kontext-max`.
        #[arg(long, default_value = "fal-flux-kontext-max")]
        backend: String,
        /// Backend for the identity-similarity gate.
        /// `fal-clip-similarity` (default) accepts both HTTPS and
        /// `data:` URLs, so local-file products work without a public
        /// upload. `roboflow-clip` is HTTPS-only.
        #[arg(long, default_value = "fal-clip-similarity")]
        identity_backend: String,
        /// Emit the planned request without hitting any API.
        #[arg(long)]
        dry_run: bool,
        /// Maximum USD spend (covers Kontext + every re-roll combined).
        #[arg(long, default_value_t = 0.0)]
        max_cost: f32,
        /// Cache root.
        #[arg(long, default_value = ".gamut-cache")]
        cache: PathBuf,
        /// Output path for the merged PNG.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Pretty-print the emitted JSON.
        #[arg(long)]
        pretty: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.cpu {
        gamut::render::force_cpu();
    }
    match cli.cmd {
        Cmd::Render {
            comp,
            out,
            sign_c2pa,
            title,
            author,
            cache_root,
            signing_cert,
            signing_key,
        } => run_render(
            comp,
            out,
            RenderC2paOpts {
                sign: sign_c2pa,
                title,
                author,
                cache_root,
                signing_cert,
                signing_key,
            },
        ),
        Cmd::Verify { comp, deep } => run_verify(comp, deep),
        Cmd::Query {
            comp,
            at,
            bbox,
            visible,
            in_safe_area: safe_sel,
            inset,
            transform_inherits: xform_sel,
            no_overlap: no_overlap_arg,
            color_at: color_at_arg,
            color_in: color_in_arg,
            max_de,
            contrast: contrast_arg,
            contrast_threshold,
            banding: banding_arg,
            on_beat: on_beat_arg,
            tolerance_ms,
            text_visible: text_visible_arg,
            text_in,
            text_tolerance,
            snapshot,
            json: _json,
            repl,
        } => {
            if repl {
                return run_repl_mode(comp);
            }
            run_query(QueryArgs {
            comp,
            at,
            bbox,
            visible,
            safe_sel,
            inset,
            xform_sel,
            no_overlap: no_overlap_arg,
            color_at: color_at_arg,
            color_in: color_in_arg,
            max_de,
            contrast: contrast_arg,
            contrast_threshold,
            banding: banding_arg,
            on_beat: on_beat_arg,
            tolerance_ms,
            text_visible: text_visible_arg,
            text_in,
            text_tolerance,
            snapshot,
        })
        }
        Cmd::Diff {
            a,
            b,
            metric,
            threshold,
            clip,
            max_diff_ratio,
            report,
        } => run_diff(a, b, metric, threshold, clip, max_diff_ratio, report),
        Cmd::Shader { op: ShaderOp::Validate { .. } } => {
            eprintln!("gamut shader: not yet implemented — tracked at wb-so23 (Phase 7a).");
            ExitCode::from(3)
        }
        Cmd::Screenplay { op: ScreenplayOp::Parse { path, pretty, out } } => {
            run_screenplay_parse(path, pretty, out)
        }
        Cmd::Velocity { op } => run_velocity(op),
        Cmd::Storyboard { op } => run_storyboard(op),
        Cmd::Continuity { op } => run_continuity(op),
        Cmd::Transitions { op } => run_transitions(op),
        Cmd::Shot { op } => run_shot(op),
        Cmd::Dialogue { op } => run_dialogue(op),
        Cmd::Captions { op } => run_captions(op),
        Cmd::Image { op } => run_image(op),
        Cmd::Music { op } => run_music(op),
        Cmd::Brief { op } => run_brief(op),
        Cmd::Director { op } => run_director(op),
        Cmd::C2pa { op } => run_c2pa(op),
    }
}

struct RenderC2paOpts {
    sign: bool,
    title: Option<String>,
    author: Option<String>,
    cache_root: Option<PathBuf>,
    signing_cert: Option<PathBuf>,
    signing_key: Option<PathBuf>,
}

fn run_c2pa(op: C2paOp) -> ExitCode {
    use gamut::c2pa_credentials::{sign_mp4, verify};
    use gamut::render_offline::Composition;
    match op {
        C2paOp::Sign {
            input,
            out,
            comp,
            title,
            author,
            cache_root,
            signing_cert,
            signing_key,
        } => {
            let (composition, root_dir) = match Composition::from_json_path(&comp) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("error loading {}: {e}", comp.display());
                    return ExitCode::from(2);
                }
            };
            let cache = cache_root.unwrap_or_else(|| root_dir.join(".gamut-cache"));
            let cache_opt = if cache.exists() { Some(cache.as_path()) } else { None };
            let key = match load_signing_key(signing_cert.as_deref(), signing_key.as_deref()) {
                Ok(k) => k,
                Err(code) => return code,
            };
            let auto_title = title.unwrap_or_else(|| {
                comp.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("gamut export")
                    .to_string()
            });
            match sign_mp4(
                &composition,
                cache_opt,
                Some(auto_title.as_str()),
                author.as_deref(),
                &input,
                &out,
                key,
            ) {
                Ok(report) => {
                    println!(
                        "signed {} → {} ({})",
                        input.display(),
                        out.display(),
                        report.summary
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("c2pa sign failed: {e}");
                    ExitCode::from(2)
                }
            }
        }
        C2paOp::Verify { input, json } => match verify(&input) {
            Ok(report) => {
                if json {
                    println!("{}", report.raw_json);
                } else {
                    println!("{}", report.summary);
                    if !report.ingredients.is_empty() {
                        println!("ingredients:");
                        for i in &report.ingredients {
                            println!("  - {i}");
                        }
                    }
                    println!("assertions:");
                    for a in &report.assertion_labels {
                        println!("  - {a}");
                    }
                }
                if report.valid {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                }
            }
            Err(e) => {
                eprintln!("c2pa verify failed: {e}");
                ExitCode::from(2)
            }
        },
    }
}

/// Load a caller-supplied signing key pair, or fall back to the bundled test
/// cert when neither is supplied. Returns `Ok(None)` for the test-cert path.
fn load_signing_key(
    cert: Option<&std::path::Path>,
    key: Option<&std::path::Path>,
) -> Result<Option<gamut::c2pa_credentials::SigningKey>, ExitCode> {
    match (cert, key) {
        (Some(c), Some(k)) => {
            let cert_pem = std::fs::read(c).map_err(|e| {
                eprintln!("c2pa: read {}: {e}", c.display());
                ExitCode::from(2)
            })?;
            let key_pem = std::fs::read(k).map_err(|e| {
                eprintln!("c2pa: read {}: {e}", k.display());
                ExitCode::from(2)
            })?;
            Ok(Some(gamut::c2pa_credentials::SigningKey {
                cert_pem,
                key_pem,
                alg: c2pa::SigningAlg::Es256,
            }))
        }
        _ => Ok(None),
    }
}

fn run_brief(op: BriefOp) -> ExitCode {
    use gamut::director::brief::AdBrief;
    match op {
        BriefOp::Check { path, json, pretty } => {
            let src = match std::fs::read_to_string(&path) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: read {}: {e}", path.display());
                    return ExitCode::from(2);
                }
            };
            let brief = match AdBrief::from_markdown(&src) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(1);
                }
            };
            let warnings = brief.warnings();
            if warnings.is_empty() {
                println!("OK");
            } else {
                println!("OK with {} warning(s):", warnings.len());
                for w in &warnings {
                    println!("  {}: {}", w.slot, w.message);
                }
            }
            if json {
                let v = brief.to_json();
                let s = if pretty {
                    serde_json::to_string_pretty(&v).unwrap()
                } else {
                    serde_json::to_string(&v).unwrap()
                };
                println!("{s}");
            }
            ExitCode::SUCCESS
        }
    }
}

fn run_director(op: DirectorOp) -> ExitCode {
    use gamut::backends::fal::FalClient;
    use gamut::director::{
        resolve_model_flag, synthesize_shot_attributes, DirectorRequest,
        FalAnyLlmBackend, ShotSkeleton,
    };
    use gamut::storyboard::Storyboard;

    let DirectorOp::Synthesize {
        brief,
        storyboard,
        out,
        model,
        style_anchor,
        pretty,
        cache,
    } = op;

    let brief_text = match std::fs::read_to_string(&brief) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("read {}: {e}", brief.display());
            return ExitCode::from(2);
        }
    };
    let sb_src = match std::fs::read_to_string(&storyboard) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("read {}: {e}", storyboard.display());
            return ExitCode::from(2);
        }
    };
    let mut sb: Storyboard = match serde_json::from_str(&sb_src) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("parse {}: {e}", storyboard.display());
            return ExitCode::from(2);
        }
    };
    if sb.shots.is_empty() {
        eprintln!("storyboard has zero shots; nothing to synthesize");
        return ExitCode::from(2);
    }

    let shots: Vec<ShotSkeleton> = sb
        .shots
        .iter()
        .map(|s| ShotSkeleton {
            id: s.id.clone(),
            subject: s.subject.clone(),
            action: shot_action_phrase(s),
        })
        .collect();

    let client = match FalClient::from_env(&cache) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("director: FAL client: {e}");
            return ExitCode::from(2);
        }
    };
    let routed = resolve_model_flag(&model);
    let llm = FalAnyLlmBackend::new(client, routed);

    let req = DirectorRequest {
        brief: brief_text,
        shots,
        style_anchor,
    };

    let attrs = match synthesize_shot_attributes(req, &llm) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("director: {e}");
            return ExitCode::from(3);
        }
    };

    for (id, a) in &attrs {
        if let Some(shot) = sb.shots.iter_mut().find(|s| &s.id == id) {
            shot.attributes = Some(a.clone());
        }
    }

    let serialized = if pretty {
        serde_json::to_string_pretty(&sb)
    } else {
        serde_json::to_string(&sb)
    };
    let json = match serialized {
        Ok(s) => s,
        Err(e) => {
            eprintln!("serialize: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = std::fs::write(&out, json) {
        eprintln!("write {}: {e}", out.display());
        return ExitCode::from(2);
    }
    eprintln!(
        "director: populated {} of {} shots → {} (model: {routed})",
        attrs.len(),
        sb.shots.len(),
        out.display()
    );
    ExitCode::SUCCESS
}

/// Pull a human-readable action phrase out of the shot's `Generation`
/// payload. The director uses it as the `action` slot in the skeleton.
fn shot_action_phrase(shot: &gamut::storyboard::Shot) -> String {
    use gamut::storyboard::Generation;
    match &shot.generation {
        Generation::Img2Vid { motion_prompt, .. } if !motion_prompt.trim().is_empty() => {
            motion_prompt.clone()
        }
        Generation::Txt2Vid { prompt, .. } if !prompt.trim().is_empty() => prompt.clone(),
        Generation::Controlnet { prompt, .. } if !prompt.trim().is_empty() => {
            prompt.clone()
        }
        Generation::StockSearch { query, .. } if !query.trim().is_empty() => query.clone(),
        Generation::Native { html } => format!("native render: {html}"),
        _ => "unspecified".into(),
    }
}

fn run_music(op: MusicOp) -> ExitCode {
    use gamut::backends::elevenlabs::{ElevenLabsClient, ElevenLabsMusicAdapter};
    use gamut::backends::fal::{FalClient, FalMusicGenAdapter};
    use gamut::backends::music::{
        RefConditionedMusicGenBackend, RefConditionedMusicRequest,
    };
    use gamut::backends::udio::UdioMusicAdapter;
    use gamut::backends::{BackendError, RunMode};
    use gamut::velocity::VelocityProfile;
    match op {
        MusicOp::Gen {
            prompt,
            velocity,
            style,
            duration,
            bpm,
            backend,
            variant,
            seed,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            // Compose the request — either from velocity or from explicit prompt+duration.
            let mut req = match (velocity.as_ref(), prompt.as_ref(), duration) {
                (Some(v_path), _, _) => {
                    let v: VelocityProfile = match std::fs::read_to_string(v_path)
                        .map_err(|e| format!("read {}: {e}", v_path.display()))
                        .and_then(|s| {
                            serde_json::from_str(&s).map_err(|e| format!("parse velocity: {e}"))
                        }) {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    };
                    let mut r = RefConditionedMusicRequest::from_velocity(&v, &style);
                    if let Some(d) = duration {
                        r.duration_secs = d;
                    }
                    // Allow `--prompt` to fully override the derived prompt while
                    // keeping the velocity-derived duration + BPM defaults.
                    if let Some(p) = prompt.as_ref() {
                        r.prompt = p.clone();
                    }
                    r
                }
                (None, Some(p), Some(d)) => RefConditionedMusicRequest::new(p, d),
                _ => {
                    eprintln!("supply either --velocity <path>, or both --prompt and --duration.");
                    return ExitCode::from(3);
                }
            };
            if let Some(b) = bpm {
                req.bpm = Some(b);
            }
            if variant.is_some() {
                req.model_variant = variant;
            }
            if let Some(s) = seed {
                req.seed = Some(s);
            }

            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live {
                    max_cost_usd: max_cost,
                }
            };

            let outcome = match backend.as_str() {
                "elevenlabs" | "elevenlabs-music" => {
                    let client = if dry_run {
                        ElevenLabsClient::with_key("dry-run", &cache)
                    } else {
                        match ElevenLabsClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend elevenlabs: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!(
                                        "set {name} or pass --dry-run to preview. \
                                         Note: the key must carry the `music_generation` \
                                         permission — TTS-only keys 401."
                                    );
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = ElevenLabsMusicAdapter::new(client);
                    adapter.generate(&req, mode)
                }
                "udio" => {
                    let adapter = UdioMusicAdapter::new(&cache);
                    adapter.generate(&req, mode)
                }
                "fal-musicgen" | "musicgen" => {
                    eprintln!(
                        "warning: --backend {backend} is DEPRECATED. MusicGen has pending \
                         training-data litigation; output is not commercial-safe. Prefer \
                         --backend elevenlabs (Merlin+Kobalt-licensed)."
                    );
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-musicgen: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalMusicGenAdapter::new(client);
                    adapter.generate(&req, mode)
                }
                other => {
                    eprintln!(
                        "unknown --backend '{other}', want elevenlabs|udio|fal-musicgen"
                    );
                    return ExitCode::from(3);
                }
            };

            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.audio_bytes > 0 {
                            if let Err(e) =
                                std::fs::copy(&outcome.response.audio_path, dest)
                            {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.audio_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!(
                        "{}",
                        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("music gen: {e}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

/// Parse `X,Y,W,H` into a `BoundingRect`. Whitespace permitted.
fn parse_region(s: &str) -> Result<gamut::image_analysis::BoundingRect, String> {
    let parts: Vec<&str> = s.split(',').map(|t| t.trim()).collect();
    if parts.len() != 4 {
        return Err(format!("region must be X,Y,W,H — got '{s}'"));
    }
    let x: u32 = parts[0].parse().map_err(|e| format!("x: {e}"))?;
    let y: u32 = parts[1].parse().map_err(|e| format!("y: {e}"))?;
    let w: u32 = parts[2].parse().map_err(|e| format!("w: {e}"))?;
    let h: u32 = parts[3].parse().map_err(|e| format!("h: {e}"))?;
    Ok(gamut::image_analysis::BoundingRect::new(x, y, w, h))
}

/// Run an image-analysis closure and emit the `{ok, result, exec_ms}`
/// JSON envelope that all four analyses share.
fn emit_analysis<T, F>(pretty: bool, f: F) -> ExitCode
where
    T: serde::Serialize,
    F: FnOnce() -> Result<T, gamut::image_analysis::AnalysisError>,
{
    let started = Instant::now();
    let outcome = f();
    let exec_ms = started.elapsed().as_millis() as u64;
    match outcome {
        Ok(result) => {
            let payload = serde_json::json!({
                "ok": true,
                "result": result,
                "exec_ms": exec_ms,
            });
            let formatted = if pretty {
                serde_json::to_string_pretty(&payload)
            } else {
                serde_json::to_string(&payload)
            };
            println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"ok":false,"error":"{e}"}}"#)));
            ExitCode::SUCCESS
        }
        Err(e) => {
            let payload = serde_json::json!({
                "ok": false,
                "error": e.to_string(),
                "exec_ms": exec_ms,
            });
            let formatted = if pretty {
                serde_json::to_string_pretty(&payload)
            } else {
                serde_json::to_string(&payload)
            };
            println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"ok":false,"error":"{e}"}}"#)));
            ExitCode::from(2)
        }
    }
}

fn run_image(op: ImageOp) -> ExitCode {
    use gamut::backends::fal::{
        FalBirefnetAdapter, FalClient, FalClipSimilarityAdapter, FalEvfSamAdapter,
        FalNanoBananaProEditAdapter, FalSeedreamEditAdapter, FalVisionVerifyAdapter,
        RoboflowClient,
    };
    use gamut::backends::roboflow::RoboflowClipAdapter;
    use gamut::backends::image::{
        compose, BgRemoveBackend, BgRemoveRequest, IdentityCheckRequest,
        IdentitySimilarityBackend, RefConditionedImgGenBackend, RefConditionedImgRequest,
        SegmentByTextBackend, SegmentByTextRequest, VisionVerifyBackend, VisionVerifyRequest,
    };
    use gamut::backends::{BackendError, RunMode};
    use gamut::image_analysis;
    match op {
        ImageOp::SceneStill {
            refs,
            hero_panel_ref,
            prompt,
            backend,
            image_size,
            seed,
            variants,
            select,
            criteria,
            max_variants_cost,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            let mut refs: Vec<String> =
                refs.into_iter().filter(|s| !s.trim().is_empty()).collect();
            if let Some(hp) = hero_panel_ref {
                let hp = hp.trim().to_string();
                if !hp.is_empty() {
                    let lo = hp.to_ascii_lowercase();
                    if !(lo.starts_with("http://") || lo.starts_with("https://")) {
                        eprintln!("--hero-panel-ref is not an http(s) URL: {hp}");
                        return ExitCode::from(3);
                    }
                    refs.insert(0, hp);
                }
            }
            if refs.is_empty() {
                eprintln!("--refs is empty (need 1-10 HTTPS URLs for seedream, 1-14 for nano-banana-pro)");
                return ExitCode::from(3);
            }
            if let Some(bad) = refs.iter().find(|u| {
                let lo = u.to_ascii_lowercase();
                !(lo.starts_with("http://") || lo.starts_with("https://"))
            }) {
                eprintln!("--refs entry is not an http(s) URL: {bad}");
                eprintln!("local-path UX ships separately (wb-m9qe); upload to a public URL for now.");
                return ExitCode::from(3);
            }
            let mut req = RefConditionedImgRequest::new(prompt, refs);
            req.image_size = image_size;
            req.seed = seed;
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            let resolved_backend = match backend.as_str() {
                "seedream" => "fal-seedream-v45-edit",
                "nano-banana-pro" | "nbp" => "fal-nano-banana-pro-edit",
                other => other,
            };
            let max_refs_for = |b: &str| -> usize {
                match b {
                    "fal-nano-banana-pro-edit" => {
                        gamut::backends::fal::nano_banana_pro::MAX_REF_IMAGES
                    }
                    _ => gamut::backends::fal::seedream::MAX_REF_IMAGES,
                }
            };
            if req.image_urls.len() > max_refs_for(resolved_backend) {
                eprintln!(
                    "--refs has {} entries, max {} for backend '{}'",
                    req.image_urls.len(),
                    max_refs_for(resolved_backend),
                    resolved_backend
                );
                return ExitCode::from(3);
            }
            if variants == 0 || variants > gamut::variants::MAX_VARIANTS {
                eprintln!(
                    "--variants must be 1..={} (got {})",
                    gamut::variants::MAX_VARIANTS,
                    variants
                );
                return ExitCode::from(3);
            }
            if variants > 1 {
                return run_scene_still_variants(
                    SceneStillVariantArgs {
                        req,
                        resolved_backend: resolved_backend.to_string(),
                        variants,
                        select_raw: select,
                        criteria,
                        max_variants_cost,
                        mode,
                        cache,
                        out,
                        pretty,
                        dry_run,
                    },
                );
            }
            let outcome = match resolved_backend {
                "fal-seedream-v45-edit" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-seedream-v45-edit: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalSeedreamEditAdapter::new(client);
                    eprintln!(
                        "scene-still: backend=fal-seedream-v45-edit refs={} est=${:.4}",
                        req.image_urls.len(),
                        adapter.estimate_cost(&req).cost_usd
                    );
                    adapter.generate(&req, mode)
                }
                "fal-nano-banana-pro-edit" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-nano-banana-pro-edit: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalNanoBananaProEditAdapter::new(client);
                    eprintln!(
                        "scene-still: backend=fal-nano-banana-pro-edit refs={} est=${:.4}",
                        req.image_urls.len(),
                        adapter.estimate_cost(&req).cost_usd
                    );
                    adapter.generate(&req, mode)
                }
                other => {
                    eprintln!(
                        "unknown --backend '{other}', want one of: \
                         seedream | fal-seedream-v45-edit | nano-banana-pro | fal-nano-banana-pro-edit"
                    );
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.image_bytes > 0 {
                            if let Err(e) = std::fs::copy(&outcome.response.image_path, dest) {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.image_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("image scene-still: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ImageOp::NegativeSpace {
            image,
            rows,
            cols,
            pretty,
        } => emit_analysis(pretty, || image_analysis::negative_space::analyze(&image, rows, cols)),
        ImageOp::Saliency {
            image,
            rows,
            cols,
            top_n,
            pretty,
        } => emit_analysis(pretty, || image_analysis::saliency::analyze(&image, rows, cols, top_n)),
        ImageOp::Ocr {
            image,
            backend,
            dry_run,
            max_cost,
            cache,
            pretty,
        } => run_image_ocr(image, backend, dry_run, max_cost, cache, pretty),
        ImageOp::Contrast {
            image,
            region,
            text_color,
            threshold,
            pretty,
        } => {
            let parsed_region = match parse_region(&region) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("image contrast: {e}");
                    return ExitCode::from(3);
                }
            };
            let parsed_color = match image_analysis::Rgb::parse_hex(&text_color) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("image contrast: {e}");
                    return ExitCode::from(3);
                }
            };
            emit_analysis(pretty, || {
                image_analysis::contrast::analyze(&image, parsed_region, parsed_color, threshold)
            })
        }
        ImageOp::Composite {
            foreground,
            background,
            out,
            scale,
            y_offset,
        } => match compose::composite_over(&foreground, &background, &out, scale, y_offset) {
            Ok((w, h)) => {
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": true,
                        "out": out.display().to_string(),
                        "width": w,
                        "height": h,
                    })
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("image composite: {e}");
                ExitCode::from(2)
            }
        },
        ImageOp::Isolate {
            image,
            prompt,
            backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            let image = match image_arg_to_url(&image) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("image isolate: {e}");
                    return ExitCode::from(2);
                }
            };
            let req = SegmentByTextRequest::new(image, prompt);
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            let outcome = match backend.as_str() {
                "fal-evf-sam" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-evf-sam: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalEvfSamAdapter::new(client);
                    adapter.segment(&req, mode)
                }
                other => {
                    eprintln!("unknown --backend '{other}', want fal-evf-sam");
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.image_bytes > 0 {
                            if let Err(e) = std::fs::copy(&outcome.response.image_path, dest) {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.image_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("image isolate: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ImageOp::IdentityCheck {
            reference,
            candidate,
            threshold,
            backend,
            dry_run,
            max_cost,
            cache,
            pretty,
        } => {
            let reference = match image_arg_to_url(&reference) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("image identity-check (reference): {e}");
                    return ExitCode::from(2);
                }
            };
            let candidate = match image_arg_to_url(&candidate) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("image identity-check (candidate): {e}");
                    return ExitCode::from(2);
                }
            };
            let req = IdentityCheckRequest::new(reference, candidate);
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            let outcome = match backend.as_str() {
                "fal-clip-similarity" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-clip-similarity: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalClipSimilarityAdapter::new(client);
                    adapter.check(&req, threshold, mode)
                }
                "roboflow-clip" => {
                    let client = if dry_run {
                        RoboflowClient::with_key("dry-run", &cache)
                    } else {
                        match RoboflowClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend roboflow-clip: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = RoboflowClipAdapter::new(client);
                    adapter.check(&req, threshold, mode)
                }
                other => {
                    eprintln!(
                        "unknown --backend '{other}', want roboflow-clip|fal-clip-similarity"
                    );
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!(
                        "{}",
                        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
                    );
                    if outcome.mode == "live" && !outcome.response.passes_threshold {
                        return ExitCode::from(1);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("image identity-check: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ImageOp::BgRemove {
            image,
            backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            let image = match image_arg_to_url(&image) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("image bg-remove: {e}");
                    return ExitCode::from(2);
                }
            };
            let req = BgRemoveRequest::new(image);
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            let outcome = match backend.as_str() {
                "fal-birefnet" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-birefnet: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalBirefnetAdapter::new(client);
                    adapter.remove_bg(&req, mode)
                }
                other => {
                    eprintln!("unknown --backend '{other}', want fal-birefnet");
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.image_bytes > 0 {
                            if let Err(e) = std::fs::copy(&outcome.response.image_path, dest) {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.image_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("image bg-remove: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ImageOp::VerifyShot {
            image,
            criteria,
            backend,
            dry_run,
            max_cost,
            cache,
            pretty,
        } => {
            if criteria.is_empty() {
                eprintln!("image verify-shot: at least one --criteria flag is required");
                return ExitCode::from(2);
            }
            let image = match image_arg_to_url(&image) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("image verify-shot: {e}");
                    return ExitCode::from(2);
                }
            };
            let req = VisionVerifyRequest::new(image, criteria);
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            let outcome = match backend.as_str() {
                "fal-vision-verify" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-vision-verify: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalVisionVerifyAdapter::new(client);
                    adapter.verify(&req, mode)
                }
                other => {
                    eprintln!("unknown --backend '{other}', want fal-vision-verify");
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    let exit = if outcome.response.overall_pass {
                        ExitCode::SUCCESS
                    } else {
                        // Non-zero exit when any criterion fails — callers can
                        // gate the render pipeline on this.
                        ExitCode::from(1)
                    };
                    exit
                }
                Err(e) => {
                    eprintln!("image verify-shot: {e}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

fn run_image_ocr(
    image: String,
    backend: Option<String>,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    pretty: bool,
) -> ExitCode {
    use gamut::backends::fal::RoboflowClient;
    use gamut::backends::image::{OcrBackend, OcrRequest};
    use gamut::backends::roboflow::RoboflowDoctrOcrAdapter;
    use gamut::backends::{BackendError, RunMode};
    use gamut::image_analysis;

    let backend = backend.unwrap_or_else(|| {
        if std::env::var("ROBOFLOW_API_KEY")
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            "roboflow-doctr".to_string()
        } else {
            "rapidocr-local".to_string()
        }
    });

    match backend.as_str() {
        "rapidocr-local" => {
            let path = std::path::PathBuf::from(&image);
            emit_analysis(pretty, || image_analysis::ocr::analyze(&path))
        }
        "roboflow-doctr" => {
            let image_url = match image_arg_to_url(&image) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("image ocr: {e}");
                    return ExitCode::from(2);
                }
            };
            let req = OcrRequest::new(image_url);
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            let client = if dry_run {
                RoboflowClient::with_key("dry-run", &cache)
            } else {
                match RoboflowClient::from_env(&cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend roboflow-doctr: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} or pass --dry-run to preview.");
                        }
                        return ExitCode::from(2);
                    }
                }
            };
            let adapter = RoboflowDoctrOcrAdapter::new(client);
            match adapter.recognize(&req, mode) {
                Ok(outcome) => {
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("image ocr: {e}");
                    ExitCode::from(2)
                }
            }
        }
        other => {
            eprintln!("unknown --backend '{other}', want roboflow-doctr or rapidocr-local");
            ExitCode::from(3)
        }
    }
}

fn run_dialogue(op: DialogueOp) -> ExitCode {
    use gamut::backends::elevenlabs::{ElevenLabsClient, ElevenLabsTtsAdapter};
    use gamut::backends::tts::{TtsRequest, VoiceIdTtsBackend};
    use gamut::backends::{BackendError, RunMode};
    match op {
        DialogueOp::Tts {
            text,
            voice,
            backend,
            model,
            stability,
            similarity,
            style,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            let req = TtsRequest {
                text,
                voice_id: voice,
                model,
                stability,
                similarity_boost: similarity,
                style,
            };
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live {
                    max_cost_usd: max_cost,
                }
            };

            let outcome = match backend.as_str() {
                "elevenlabs" => {
                    let client = if dry_run {
                        ElevenLabsClient::with_key("dry-run", &cache)
                    } else {
                        match ElevenLabsClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend elevenlabs: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!(
                                        "set {name} or pass --dry-run to preview."
                                    );
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = ElevenLabsTtsAdapter::new(client);
                    adapter.synthesize(&req, mode)
                }
                "fal-kokoro" => {
                    use gamut::backends::fal::{FalClient, FalKokoroAdapter};
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-kokoro: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!(
                                        "set {name} or pass --dry-run to preview."
                                    );
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalKokoroAdapter::new(client);
                    adapter.synthesize(&req, mode)
                }
                other => {
                    eprintln!("unknown --backend '{other}', want elevenlabs|fal-kokoro");
                    return ExitCode::from(3);
                }
            };

            match outcome {
                Ok(outcome) => {
                    // Copy the cached MP3 to `--out` if requested.
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.audio_bytes > 0 {
                            if let Err(e) =
                                std::fs::copy(&outcome.response.audio_path, dest)
                            {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.audio_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!(
                        "{}",
                        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("dialogue tts: {e}");
                    ExitCode::from(2)
                }
            }
        }
        DialogueOp::Captions {
            audio,
            text,
            backend,
            duration_ms,
            style,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => run_dialogue_captions(
            audio,
            text,
            backend,
            duration_ms,
            style,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_dialogue_captions(
    audio: String,
    text: String,
    backend: String,
    duration_ms: u32,
    style: Option<String>,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
) -> ExitCode {
    use gamut::backends::captions::{
        CaptionsBackend, CaptionsRequest, SyntheticEqualPacingAdapter,
    };
    use gamut::backends::fal::{FalClient, FalWhisperWordsAdapter};
    use gamut::backends::{BackendError, RunMode};

    let mut req = CaptionsRequest::new(audio, text);
    req.duration_ms = duration_ms;

    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live {
            max_cost_usd: max_cost,
        }
    };

    let outcome = match backend.as_str() {
        "fal-whisper-words" => {
            let client = if dry_run {
                FalClient::with_key("dry-run", &cache)
            } else {
                match FalClient::from_env(&cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend fal-whisper-words: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} or pass --dry-run to preview.");
                        }
                        return ExitCode::from(2);
                    }
                }
            };
            let adapter = FalWhisperWordsAdapter::new(client);
            adapter.captions(&req, mode)
        }
        "synthetic" => SyntheticEqualPacingAdapter::new().captions(&req, mode),
        other => {
            eprintln!("unknown --backend '{other}', want fal-whisper-words|synthetic");
            return ExitCode::from(3);
        }
    };

    match outcome {
        Ok(outcome) => {
            let payload = serde_json::json!({
                "mode": outcome.mode,
                "provider": outcome.provider,
                "request_hash": outcome.request_hash,
                "cached": outcome.cached,
                "cost_estimate_usd": outcome.cost_estimate_usd,
                "style": style,
                "result": outcome.response,
            });
            let formatted = if pretty {
                serde_json::to_string_pretty(&payload)
            } else {
                serde_json::to_string(&payload)
            };
            let text = formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#));
            if let Some(path) = out.as_ref() {
                if let Err(e) = std::fs::write(path, &text) {
                    eprintln!("write {}: {e}", path.display());
                    return ExitCode::from(2);
                }
            } else {
                println!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("dialogue captions: {e}");
            ExitCode::from(2)
        }
    }
}

fn run_captions(op: CaptionsOp) -> ExitCode {
    use gamut::backends::captions::{render_overlay_html, CaptionsResult, OverlayConfig, OverlayStyle};
    match op {
        CaptionsOp::Overlay {
            r#in,
            style,
            duration,
            width,
            height,
            out,
        } => {
            let raw = match std::fs::read_to_string(&r#in) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("read {}: {e}", r#in.display());
                    return ExitCode::from(2);
                }
            };
            // Two shapes accepted: a bare CaptionsResult, OR the
            // wrapped payload `gamut dialogue captions` emits
            // (`{result: {...}, style: "..."}`).
            let value: serde_json::Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("parse captions JSON: {e}");
                    return ExitCode::from(2);
                }
            };
            let (result_val, embedded_style) = if value.get("result").is_some() {
                (
                    value.get("result").cloned().unwrap_or(serde_json::Value::Null),
                    value
                        .get("style")
                        .and_then(|s| s.as_str())
                        .map(|s| s.to_string()),
                )
            } else {
                (value, None)
            };
            let result: CaptionsResult = match serde_json::from_value(result_val) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("decode CaptionsResult: {e}");
                    return ExitCode::from(2);
                }
            };
            // CLI --style overrides the embedded style only when caller
            // didn't pass the default; here we trust the CLI flag.
            let style_str = if style == "hormozi" {
                embedded_style.unwrap_or(style)
            } else {
                style
            };
            let parsed_style = match OverlayStyle::from_str(&style_str) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(3);
                }
            };
            let cfg = OverlayConfig {
                style: parsed_style,
                duration_ms: duration,
                width_px: width,
                height_px: height,
            };
            let html = render_overlay_html(&result, &cfg);
            if let Err(e) = std::fs::write(&out, html) {
                eprintln!("write {}: {e}", out.display());
                return ExitCode::from(2);
            }
            println!(
                "{{\"out\":\"{}\",\"style\":\"{}\"}}",
                out.display(),
                parsed_style.as_str()
            );
            ExitCode::SUCCESS
        }
    }
}

fn run_shot(op: ShotOp) -> ExitCode {
    use gamut::backends::fal::{
        FalClient, FalFluxSchnellAdapter, FalKlingO1Adapter, FalWanI2vAdapter, FalWanT2vAdapter,
    };
    use gamut::backends::image::{Txt2ImgBackend, Txt2ImgRequest};
    use gamut::backends::pexels::PexelsAdapter;
    use gamut::backends::pond5::Pond5Adapter;
    use gamut::backends::stock::{Orientation, StockSearchBackend, StockSearchRequest};
    use gamut::backends::video::{Txt2VidGenBackend, Txt2VidRequest};
    use gamut::backends::{BackendError, RunMode};
    match op {
        ShotOp::Txt2Vid {
            prompt,
            backend,
            duration,
            aspect,
            negative,
            no_default_negatives,
            seed,
            variants,
            select,
            max_variants_cost,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            let req = Txt2VidRequest {
                prompt,
                negative_prompt: negative,
                apply_default_negatives: !no_default_negatives,
                duration_secs: duration,
                aspect_ratio: aspect,
                seed,
            };
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live {
                    max_cost_usd: max_cost,
                }
            };
            if variants == 0 || variants > gamut::variants::MAX_VARIANTS {
                eprintln!(
                    "--variants must be 1..={} (got {})",
                    gamut::variants::MAX_VARIANTS,
                    variants
                );
                return ExitCode::from(3);
            }
            if variants > 1 {
                return run_txt2vid_variants(Txt2VidVariantArgs {
                    req,
                    backend,
                    variants,
                    select_raw: select,
                    max_variants_cost,
                    mode,
                    cache,
                    out,
                    pretty,
                    dry_run,
                });
            }
            let outcome = match backend.as_str() {
                "fal-wan-t2v" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-wan-t2v: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalWanT2vAdapter::new(client);
                    adapter.generate(&req, mode)
                }
                other => {
                    eprintln!("unknown --backend '{other}', want fal-wan-t2v");
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.video_bytes > 0 {
                            if let Err(e) =
                                std::fs::copy(&outcome.response.video_path, dest)
                            {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.video_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!(
                        "{}",
                        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("shot txt2vid: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ShotOp::Img2Vid {
            image,
            prompt,
            first_frame,
            last_frame,
            backend,
            duration,
            aspect,
            negative,
            no_default_negatives,
            seed,
            variants,
            select,
            max_variants_cost,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            use gamut::backends::video::{Img2VidGenBackend, Img2VidRequest};
            // Two invocation shapes share the positionals:
            //   legacy:  `img2vid IMAGE PROMPT`              (--first-frame absent)
            //   chained: `img2vid PROMPT --first-frame URL`  (first positional is prompt)
            let (image_arg, prompt) = match first_frame {
                Some(ff) => (ff, image),
                None => match prompt {
                    Some(p) => (image, p),
                    None => {
                        eprintln!(
                            "shot img2vid: missing PROMPT — pass `IMAGE PROMPT` positionally or `PROMPT --first-frame URL`"
                        );
                        return ExitCode::from(2);
                    }
                },
            };
            let image = match image_arg_to_url(&image_arg) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("shot img2vid: {e}");
                    return ExitCode::from(2);
                }
            };
            let last_frame_url = match last_frame.as_ref() {
                Some(arg) => match image_arg_to_url(arg) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        eprintln!("shot img2vid --last-frame: {e}");
                        return ExitCode::from(2);
                    }
                },
                None => None,
            };
            if last_frame_url.is_some() && backend != "fal-kling-o1" {
                eprintln!(
                    "shot img2vid: --last-frame requires --backend fal-kling-o1 (got '{backend}')"
                );
                return ExitCode::from(2);
            }
            let req = Img2VidRequest {
                image,
                prompt,
                last_frame_url,
                negative_prompt: negative,
                apply_default_negatives: !no_default_negatives,
                duration_secs: duration,
                aspect_ratio: aspect,
                seed,
            };
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            if variants == 0 || variants > gamut::variants::MAX_VARIANTS {
                eprintln!(
                    "--variants must be 1..={} (got {})",
                    gamut::variants::MAX_VARIANTS,
                    variants
                );
                return ExitCode::from(3);
            }
            if variants > 1 {
                return run_img2vid_variants(Img2VidVariantArgs {
                    req,
                    backend,
                    variants,
                    select_raw: select,
                    max_variants_cost,
                    mode,
                    cache,
                    out,
                    pretty,
                    dry_run,
                });
            }
            let outcome = match backend.as_str() {
                "fal-wan-i2v" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-wan-i2v: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalWanI2vAdapter::new(client);
                    adapter.generate(&req, mode)
                }
                "fal-kling-o1" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-kling-o1: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalKlingO1Adapter::new(client);
                    adapter.generate(&req, mode)
                }
                other => {
                    eprintln!(
                        "unknown --backend '{other}', want fal-wan-i2v or fal-kling-o1"
                    );
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.video_bytes > 0 {
                            if let Err(e) = std::fs::copy(&outcome.response.video_path, dest) {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.video_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("shot img2vid: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ShotOp::Still {
            prompt,
            backend,
            image_size,
            seed,
            variants,
            select,
            criteria,
            max_variants_cost,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => {
            let mut req = Txt2ImgRequest::new(prompt);
            req.image_size = image_size;
            req.seed = seed;
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: max_cost }
            };
            if variants == 0 || variants > gamut::variants::MAX_VARIANTS {
                eprintln!(
                    "--variants must be 1..={} (got {})",
                    gamut::variants::MAX_VARIANTS,
                    variants
                );
                return ExitCode::from(3);
            }
            if variants > 1 {
                return run_shot_still_variants(ShotStillVariantArgs {
                    req,
                    backend,
                    variants,
                    select_raw: select,
                    criteria,
                    max_variants_cost,
                    mode,
                    cache,
                    out,
                    pretty,
                    dry_run,
                });
            }
            let outcome = match backend.as_str() {
                "fal-flux-schnell" => {
                    let client = if dry_run {
                        FalClient::with_key("dry-run", &cache)
                    } else {
                        match FalClient::from_env(&cache) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("backend fal-flux-schnell: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    let adapter = FalFluxSchnellAdapter::new(client);
                    adapter.generate(&req, mode)
                }
                other => {
                    eprintln!("unknown --backend '{other}', want fal-flux-schnell");
                    return ExitCode::from(3);
                }
            };
            match outcome {
                Ok(outcome) => {
                    if let Some(dest) = out.as_ref() {
                        if outcome.response.image_bytes > 0 {
                            if let Err(e) = std::fs::copy(&outcome.response.image_path, dest) {
                                eprintln!(
                                    "copy {} → {}: {e}",
                                    outcome.response.image_path.display(),
                                    dest.display()
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    let payload = serde_json::json!({
                        "mode": outcome.mode,
                        "provider": outcome.provider,
                        "request_hash": outcome.request_hash,
                        "cached": outcome.cached,
                        "cost_estimate_usd": outcome.cost_estimate_usd,
                        "result": outcome.response,
                    });
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&payload)
                    } else {
                        serde_json::to_string(&payload)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("shot still: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ShotOp::Search {
            query,
            backend,
            orientation,
            min_duration,
            max_duration,
            per_page,
            page,
            dry_run,
            max_cost,
            cache,
            pretty,
        } => {
            let orient = match orientation.as_deref() {
                None => None,
                Some("landscape") => Some(Orientation::Landscape),
                Some("portrait") => Some(Orientation::Portrait),
                Some("square") => Some(Orientation::Square),
                Some(other) => {
                    eprintln!("invalid --orientation '{other}', want landscape|portrait|square");
                    return ExitCode::from(3);
                }
            };
            let req = StockSearchRequest {
                query,
                orientation: orient,
                min_duration_secs: min_duration,
                max_duration_secs: max_duration,
                per_page,
                page,
            };
            let mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live {
                    max_cost_usd: max_cost,
                }
            };

            let outcome = match backend.as_str() {
                "pexels" => {
                    let adapter = if dry_run {
                        // Dry-run doesn't need a real key.
                        PexelsAdapter::with_key("dry-run", &cache)
                    } else {
                        match PexelsAdapter::from_env(&cache) {
                            Ok(a) => a,
                            Err(e) => {
                                eprintln!("backend pexels: {e}");
                                if let BackendError::MissingCredential(name) = &e {
                                    eprintln!("set {name} or pass --dry-run to preview.");
                                }
                                return ExitCode::from(2);
                            }
                        }
                    };
                    serialize_search(adapter.search(&req, mode))
                }
                "pond5" => {
                    let adapter = Pond5Adapter::default();
                    serialize_search(adapter.search(&req, mode))
                }
                other => {
                    eprintln!("unknown --backend '{other}', want pexels|pond5");
                    return ExitCode::from(3);
                }
            };

            match outcome {
                Ok(json) => {
                    let formatted = if pretty {
                        serde_json::to_string_pretty(&json)
                    } else {
                        serde_json::to_string(&json)
                    };
                    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("shot search: {e}");
                    ExitCode::from(2)
                }
            }
        }
        ShotOp::Fix {
            input,
            instruction,
            region,
            image_w,
            image_h,
            guidance,
            steps,
            seed,
            backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => run_shot_fix(
            input, instruction, region, image_w, image_h, guidance, steps, seed, backend,
            dry_run, max_cost, cache, out, pretty,
        ),
        ShotOp::FixFromVerify {
            input,
            verify_report,
            backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => run_shot_fix_from_verify(
            input,
            verify_report,
            backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        ),
        ShotOp::Upscale {
            input,
            model,
            target,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => run_shot_upscale(input, model, target, dry_run, max_cost, cache, out, pretty),
        ShotOp::RefineFace {
            input,
            detector,
            refiner,
            refine_strength,
            refine_prompt,
            pad,
            mask_grow,
            mask_blur,
            min_confidence,
            seed,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => run_shot_refine_face(RefineFaceArgs {
            input,
            detector,
            refiner,
            refine_strength,
            refine_prompt,
            pad,
            mask_grow,
            mask_blur,
            min_confidence,
            seed,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        }),
        ShotOp::InsertIntoScene {
            product,
            scene,
            threshold,
            strict_identity,
            seed,
            backend,
            identity_backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        } => run_shot_insert_into_scene(InsertIntoSceneArgs {
            product,
            scene,
            threshold,
            strict_identity,
            seed,
            backend,
            identity_backend,
            dry_run,
            max_cost,
            cache,
            out,
            pretty,
        }),
    }
}

/// Argument bundle for `run_shot_refine_face`. Keeps the handler
/// signature out of clippy's `too_many_arguments` cone — the CLI
/// surfaces fifteen knobs, all useful.
struct RefineFaceArgs {
    input: String,
    detector: String,
    refiner: String,
    refine_strength: f32,
    refine_prompt: String,
    pad: f32,
    mask_grow: u32,
    mask_blur: f32,
    min_confidence: f32,
    seed: Option<u64>,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
}

fn run_shot_refine_face(a: RefineFaceArgs) -> ExitCode {
    use gamut::backends::cache::AssetCache;
    use gamut::backends::fal::{FalClient, FalFluxDevImg2ImgAdapter};
    use gamut::backends::image::{
        FaceDetectBackend, FaceDetectRequest, LowDenoiseImg2ImgBackend,
        LowDenoiseImg2ImgRequest,
    };
    use gamut::backends::roboflow::RoboflowFaceDetectAdapter;
    use gamut::backends::{BackendError, RunMode};
    use gamut::image_analysis::face_refine::{build_face_mask, crop_with_padding, paste_back};

    if a.detector != "roboflow-face-detection-mik1i" {
        eprintln!(
            "shot refine-face: unknown --detector '{}' (want roboflow-face-detection-mik1i)",
            a.detector
        );
        return ExitCode::from(3);
    }
    if a.refiner != "fal-flux-dev-img2img" {
        eprintln!(
            "shot refine-face: unknown --refiner '{}' (want fal-flux-dev-img2img)",
            a.refiner
        );
        return ExitCode::from(3);
    }

    let source_url = match image_arg_to_url(&a.input) {
        Ok(u) => u,
        Err(e) => {
            eprintln!("shot refine-face: {e}");
            return ExitCode::from(2);
        }
    };
    if source_url.starts_with("data:") && !a.dry_run {
        eprintln!(
            "shot refine-face: face detector requires an https:// URL — local-path input \
             support requires a public-upload helper (tracked separately). Pass a URL instead."
        );
        return ExitCode::from(2);
    }

    let mode = if a.dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live {
            max_cost_usd: a.max_cost,
        }
    };

    // 1. Detect.
    let detect_cache = AssetCache::new(&a.cache);
    let detector = if a.dry_run {
        RoboflowFaceDetectAdapter::with_key("dry-run", detect_cache)
    } else {
        match RoboflowFaceDetectAdapter::from_env(detect_cache) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("shot refine-face: detector: {e}");
                if let BackendError::MissingCredential(name) = &e {
                    eprintln!("set {name} or pass --dry-run.");
                }
                return ExitCode::from(2);
            }
        }
    };
    let detect_req = FaceDetectRequest::new(&source_url).with_min_confidence(a.min_confidence);
    let detect_out = match detector.detect_faces(&detect_req, mode) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("shot refine-face: detect: {e}");
            return ExitCode::from(2);
        }
    };
    let detections = detect_out.response.detections.clone();
    let no_face = detections.is_empty();

    // 2. Refine each detected face (skip silently when none).
    let refiner_client = if a.dry_run {
        FalClient::with_key("dry-run", &a.cache)
    } else {
        match FalClient::from_env(&a.cache) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("shot refine-face: refiner: {e}");
                if let BackendError::MissingCredential(name) = &e {
                    eprintln!("set {name} or pass --dry-run.");
                }
                return ExitCode::from(2);
            }
        }
    };
    let refiner = FalFluxDevImg2ImgAdapter::new(refiner_client);

    let mut steps: Vec<serde_json::Value> = Vec::new();
    let mut final_path: Option<PathBuf> = None;

    if !a.dry_run && !no_face {
        // Load the original once.
        let original_bytes = match download_or_read(&source_url) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("shot refine-face: fetch source: {e}");
                return ExitCode::from(2);
            }
        };
        let mut working = match image::load_from_memory(&original_bytes) {
            Ok(img) => img,
            Err(e) => {
                eprintln!("shot refine-face: decode source: {e}");
                return ExitCode::from(2);
            }
        };
        for (i, det) in detections.iter().enumerate() {
            let (crop_img, padded_bbox) = crop_with_padding(&working, det.bbox, a.pad);
            let (cw, ch) = image::GenericImageView::dimensions(&crop_img);
            // Stash the crop on disk so the refiner can read it back —
            // Fal needs a URL or a data: URL, so we encode inline.
            let mut crop_png: Vec<u8> = Vec::new();
            if let Err(e) = crop_img.write_to(
                &mut std::io::Cursor::new(&mut crop_png),
                image::ImageFormat::Png,
            ) {
                eprintln!("shot refine-face: encode crop: {e}");
                return ExitCode::from(2);
            }
            let b64 = gamut::backends::util::base64_encode(&crop_png);
            let crop_url = format!("data:image/png;base64,{b64}");
            let refine_req = LowDenoiseImg2ImgRequest {
                image_url: crop_url,
                prompt: a.refine_prompt.clone(),
                strength: a.refine_strength,
                num_inference_steps: None,
                seed: a.seed,
            };
            let refine_out = match refiner.refine(&refine_req, mode) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("shot refine-face: refine face #{i}: {e}");
                    return ExitCode::from(2);
                }
            };
            let refined_img = match image::open(&refine_out.response.image_path) {
                Ok(img) => img,
                Err(e) => {
                    eprintln!("shot refine-face: decode refined: {e}");
                    return ExitCode::from(2);
                }
            };
            let mask = build_face_mask(cw, ch, a.mask_grow, a.mask_blur);
            working = paste_back(working, refined_img, padded_bbox, mask);
            steps.push(serde_json::json!({
                "face_index": i,
                "bbox": det.bbox,
                "padded_bbox": padded_bbox,
                "confidence": det.confidence,
                "refine": {
                    "provider": refine_out.provider,
                    "cached": refine_out.cached,
                    "request_hash": refine_out.request_hash,
                    "cost_estimate_usd": refine_out.cost_estimate_usd,
                }
            }));
        }
        if let Some(dest) = a.out.as_ref() {
            if let Err(e) = working.save(dest) {
                eprintln!("shot refine-face: write {}: {e}", dest.display());
                return ExitCode::from(2);
            }
            final_path = Some(dest.clone());
        }
    }

    let payload = serde_json::json!({
        "mode": detect_out.mode,
        "detect": {
            "provider": detect_out.provider,
            "request_hash": detect_out.request_hash,
            "cached": detect_out.cached,
            "cost_estimate_usd": detect_out.cost_estimate_usd,
            "image_width": detect_out.response.image_width,
            "image_height": detect_out.response.image_height,
            "detections": detect_out.response.detections,
        },
        "skipped": no_face,
        "steps": steps,
        "output_path": final_path.as_ref().map(|p| p.display().to_string()),
    });
    let formatted = if a.pretty {
        serde_json::to_string_pretty(&payload)
    } else {
        serde_json::to_string(&payload)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );
    if no_face {
        eprintln!("shot refine-face: no face detected at min-confidence={}, returning input unchanged.", a.min_confidence);
    }
    ExitCode::SUCCESS
}

/// Fetch bytes from an `https://` URL, or read them from a local
/// `data:` URL or file path. Used by the face-refine handler to pull
/// the original image so it can run the in-memory crop / paste-back.
fn download_or_read(url: &str) -> Result<Vec<u8>, String> {
    if let Some(rest) = url.strip_prefix("data:") {
        let comma = rest.find(',').ok_or_else(|| "malformed data: URL".to_string())?;
        let payload = &rest[comma + 1..];
        return gamut::backends::util::base64_decode(payload)
            .map_err(|e| format!("decode data: URL: {e}"));
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        let resp = ureq::get(url).call().map_err(|e| e.to_string())?;
        let mut buf = Vec::with_capacity(64 * 1024);
        std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)
            .map_err(|e| format!("read body: {e}"))?;
        return Ok(buf);
    }
    std::fs::read(url).map_err(|e| format!("read {url}: {e}"))
}

/// Which adapter the CLI's `auto` mode picks for a given input path.
/// Pulled out so the dispatch table is unit-testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpscaleModel {
    Supir,
    Seedvr2,
}

fn pick_model_auto(input: &str) -> Option<UpscaleModel> {
    let lower = input.split('?').next().unwrap_or(input).to_lowercase();
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
    {
        Some(UpscaleModel::Supir)
    } else if lower.ends_with(".mp4")
        || lower.ends_with(".mov")
        || lower.ends_with(".webm")
        || lower.ends_with(".mkv")
    {
        Some(UpscaleModel::Seedvr2)
    } else {
        None
    }
}

fn resolve_model(model: &str, input: &str) -> Result<UpscaleModel, String> {
    match model {
        "supir" => Ok(UpscaleModel::Supir),
        "seedvr2-7b" | "seedvr2" | "topaz-video" => Ok(UpscaleModel::Seedvr2),
        "auto" => pick_model_auto(input).ok_or_else(|| {
            format!("auto mode could not pick a model from input '{input}' (unknown extension)")
        }),
        other => Err(format!(
            "unknown --model '{other}' — want seedvr2-7b | supir | auto"
        )),
    }
}

/// Parsed target spec. `Scale(f)` for `2x`/`4x`, `Resolution(w,h)` for
/// `1080p`/`4k`/explicit `WxH`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum UpscaleTarget {
    Scale(f32),
    Resolution(u32, u32),
}

fn parse_target(spec: &str) -> Result<UpscaleTarget, String> {
    let s = spec.trim().to_lowercase();
    if let Some(num) = s.strip_suffix('x') {
        return num
            .parse::<f32>()
            .map(UpscaleTarget::Scale)
            .map_err(|_| format!("bad scale target '{spec}'"));
    }
    match s.as_str() {
        "1080p" | "fhd" => Ok(UpscaleTarget::Resolution(1920, 1080)),
        "4k" | "uhd" => Ok(UpscaleTarget::Resolution(3840, 2160)),
        "720p" => Ok(UpscaleTarget::Resolution(1280, 720)),
        _ => {
            if let Some((w, h)) = s.split_once('x') {
                if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                    return Ok(UpscaleTarget::Resolution(w, h));
                }
            }
            Err(format!("unrecognized --target '{spec}' (want 2x|4x|1080p|4k|WxH)"))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_shot_upscale(
    input: String,
    model: String,
    target: String,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalSupirAdapter, FalTopazVideoUpscaleAdapter};
    use gamut::backends::image::{UpscaleBackend, UpscaleRequest};
    use gamut::backends::{BackendError, RunMode};

    let picked = match resolve_model(&model, &input) {
        Ok(m) => m,
        Err(msg) => {
            eprintln!("shot upscale: {msg}");
            return ExitCode::from(3);
        }
    };
    let target = match parse_target(&target) {
        Ok(t) => t,
        Err(msg) => {
            eprintln!("shot upscale: {msg}");
            return ExitCode::from(3);
        }
    };
    let mut req = UpscaleRequest::new(input);
    match target {
        UpscaleTarget::Scale(s) => req.target_scale = s,
        UpscaleTarget::Resolution(w, h) => {
            req.target_resolution = Some((w, h));
            req.target_scale = 2.0;
        }
    }
    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live {
            max_cost_usd: max_cost,
        }
    };
    let client = if dry_run {
        FalClient::with_key("dry-run", &cache)
    } else {
        match FalClient::from_env(&cache) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("shot upscale: {e}");
                if let BackendError::MissingCredential(name) = &e {
                    eprintln!("set {name} or pass --dry-run to preview.");
                }
                return ExitCode::from(2);
            }
        }
    };
    let outcome = match picked {
        UpscaleModel::Supir => FalSupirAdapter::new(client).upscale(&req, mode),
        UpscaleModel::Seedvr2 => FalTopazVideoUpscaleAdapter::new(client).upscale(&req, mode),
    };
    match outcome {
        Ok(outcome) => {
            if let Some(dest) = out.as_ref() {
                if outcome.response.output_bytes > 0 {
                    if let Err(e) = std::fs::copy(&outcome.response.output_path, dest) {
                        eprintln!(
                            "copy {} → {}: {e}",
                            outcome.response.output_path.display(),
                            dest.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
            let payload = serde_json::json!({
                "mode": outcome.mode,
                "provider": outcome.provider,
                "request_hash": outcome.request_hash,
                "cached": outcome.cached,
                "cost_estimate_usd": outcome.cost_estimate_usd,
                "result": outcome.response,
            });
            let formatted = if pretty {
                serde_json::to_string_pretty(&payload)
            } else {
                serde_json::to_string(&payload)
            };
            println!(
                "{}",
                formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("shot upscale: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod cli_upscale_tests {
    use super::*;

    #[test]
    fn auto_mode_picks_supir_for_images() {
        assert_eq!(pick_model_auto("foo.png"), Some(UpscaleModel::Supir));
        assert_eq!(pick_model_auto("https://x/y.JPG"), Some(UpscaleModel::Supir));
        assert_eq!(pick_model_auto("a.webp?token=x"), Some(UpscaleModel::Supir));
    }

    #[test]
    fn auto_mode_picks_seedvr2_for_video() {
        assert_eq!(pick_model_auto("clip.mp4"), Some(UpscaleModel::Seedvr2));
        assert_eq!(pick_model_auto("https://x/y.MOV"), Some(UpscaleModel::Seedvr2));
        assert_eq!(pick_model_auto("a.webm?q=1"), Some(UpscaleModel::Seedvr2));
    }

    #[test]
    fn auto_mode_returns_none_for_unknown_ext() {
        assert_eq!(pick_model_auto("foo.bin"), None);
        assert_eq!(pick_model_auto("foo"), None);
    }

    #[test]
    fn resolve_model_explicit_wins() {
        assert_eq!(resolve_model("supir", "anything.mp4"), Ok(UpscaleModel::Supir));
        assert_eq!(resolve_model("seedvr2-7b", "anything.png"), Ok(UpscaleModel::Seedvr2));
    }

    #[test]
    fn resolve_model_auto_uses_extension() {
        assert_eq!(resolve_model("auto", "foo.png"), Ok(UpscaleModel::Supir));
        assert_eq!(resolve_model("auto", "foo.mp4"), Ok(UpscaleModel::Seedvr2));
        assert!(resolve_model("auto", "foo").is_err());
    }

    #[test]
    fn resolve_model_rejects_unknown() {
        assert!(resolve_model("magic-upscale", "foo.png").is_err());
    }

    #[test]
    fn parse_target_handles_scales() {
        assert_eq!(parse_target("2x"), Ok(UpscaleTarget::Scale(2.0)));
        assert_eq!(parse_target("4x"), Ok(UpscaleTarget::Scale(4.0)));
    }

    #[test]
    fn parse_target_handles_named_resolutions() {
        assert_eq!(parse_target("1080p"), Ok(UpscaleTarget::Resolution(1920, 1080)));
        assert_eq!(parse_target("4k"), Ok(UpscaleTarget::Resolution(3840, 2160)));
    }

    #[test]
    fn parse_target_handles_explicit_wxh() {
        assert_eq!(parse_target("2560x1440"), Ok(UpscaleTarget::Resolution(2560, 1440)));
    }

    #[test]
    fn parse_target_rejects_garbage() {
        assert!(parse_target("biggest").is_err());
        assert!(parse_target("zx").is_err());
    }
}

fn run_shot_fix(
    input: String,
    instruction: String,
    region: Option<String>,
    image_w: Option<u32>,
    image_h: Option<u32>,
    guidance: Option<f32>,
    steps: Option<u32>,
    seed: Option<u64>,
    backend: String,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalKontextMaxAdapter};
    use gamut::backends::image::{
        region_to_instruction_hint, InstructionEditBackend, InstructionEditRequest,
    };
    use gamut::backends::{BackendError, RunMode};

    let source_url = match image_arg_to_url(&input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("shot fix --input: {e}");
            return ExitCode::from(2);
        }
    };

    let final_instruction = match region.as_deref() {
        None => instruction,
        Some(spec) => {
            let bbox = match parse_bbox(spec) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("shot fix --region: {e}");
                    return ExitCode::from(2);
                }
            };
            let (w, h) = match resolve_image_dims(&input, image_w, image_h) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("shot fix --region: {e}");
                    return ExitCode::from(2);
                }
            };
            let hint = region_to_instruction_hint(bbox, w, h);
            format!("{hint}, {instruction}")
        }
    };

    let mut req = InstructionEditRequest::new(source_url, final_instruction);
    req.guidance_scale = guidance;
    req.num_inference_steps = steps;
    req.seed = seed;

    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live {
            max_cost_usd: max_cost,
        }
    };

    let outcome = match backend.as_str() {
        "fal-flux-kontext-max" => {
            let client = if dry_run {
                FalClient::with_key("dry-run", &cache)
            } else {
                match FalClient::from_env(&cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend fal-flux-kontext-max: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} or pass --dry-run to preview.");
                        }
                        return ExitCode::from(2);
                    }
                }
            };
            FalKontextMaxAdapter::new(client).instruction_edit(&req, mode)
        }
        other => {
            eprintln!("unknown --backend '{other}', want fal-flux-kontext-max");
            return ExitCode::from(3);
        }
    };

    match outcome {
        Ok(outcome) => {
            if let Some(dest) = out.as_ref() {
                if outcome.response.image_bytes > 0 {
                    if let Err(e) = std::fs::copy(&outcome.response.image_path, dest) {
                        eprintln!(
                            "copy {} → {}: {e}",
                            outcome.response.image_path.display(),
                            dest.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
            let payload = serde_json::json!({
                "mode": outcome.mode,
                "provider": outcome.provider,
                "request_hash": outcome.request_hash,
                "cached": outcome.cached,
                "cost_estimate_usd": outcome.cost_estimate_usd,
                "instruction": req.instruction,
                "result": outcome.response,
            });
            let formatted = if pretty {
                serde_json::to_string_pretty(&payload)
            } else {
                serde_json::to_string(&payload)
            };
            println!(
                "{}",
                formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("shot fix: {e}");
            ExitCode::from(2)
        }
    }
}

fn run_shot_fix_from_verify(
    input: String,
    verify_report: PathBuf,
    backend: String,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalKontextMaxAdapter};
    use gamut::backends::image::{
        finding_to_kontext_instruction, Finding, InstructionEditBackend, InstructionEditRequest,
        VisionVerifyResult,
    };
    use gamut::backends::{BackendError, RunMode};

    let raw = match std::fs::read_to_string(&verify_report) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("shot fix-from-verify --verify-report: {e}");
            return ExitCode::from(2);
        }
    };
    let findings: Vec<Finding> = match parse_verify_findings(&raw) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("shot fix-from-verify: cannot decode report — {e}");
            return ExitCode::from(2);
        }
    };
    let instructions: Vec<(String, String)> = findings
        .iter()
        .filter_map(|f| {
            finding_to_kontext_instruction(f).map(|i| (f.criterion.clone(), i))
        })
        .collect();

    if instructions.is_empty() {
        let payload = serde_json::json!({
            "mode": "skipped",
            "reason": "no Fail findings in report",
            "input": input,
        });
        let formatted = if pretty {
            serde_json::to_string_pretty(&payload)
        } else {
            serde_json::to_string(&payload)
        };
        println!("{}", formatted.unwrap_or_default());
        return ExitCode::SUCCESS;
    }

    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live {
            max_cost_usd: max_cost,
        }
    };

    if backend != "fal-flux-kontext-max" {
        eprintln!("unknown --backend '{backend}', want fal-flux-kontext-max");
        return ExitCode::from(3);
    }

    let client = if dry_run {
        FalClient::with_key("dry-run", &cache)
    } else {
        match FalClient::from_env(&cache) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("backend fal-flux-kontext-max: {e}");
                if let BackendError::MissingCredential(name) = &e {
                    eprintln!("set {name} or pass --dry-run to preview.");
                }
                return ExitCode::from(2);
            }
        }
    };
    let adapter = FalKontextMaxAdapter::new(client);

    let mut current_source = match image_arg_to_url(&input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("shot fix-from-verify --input: {e}");
            return ExitCode::from(2);
        }
    };
    let mut steps_out = Vec::with_capacity(instructions.len());
    let mut final_path: Option<PathBuf> = None;
    let mut total_cost = 0.0f32;

    for (criterion, instr) in &instructions {
        let mut req = InstructionEditRequest::new(current_source.clone(), instr.clone());
        req.seed = None;
        match adapter.instruction_edit(&req, mode) {
            Ok(outcome) => {
                total_cost += outcome.cost_estimate_usd;
                let img_path = outcome.response.image_path.clone();
                let next_source = if mode.is_live() && outcome.response.image_bytes > 0 {
                    // Re-feed: convert the produced image (local cache
                    // path) into a `data:` URL so the next call sees it.
                    match image_arg_to_url(&img_path.to_string_lossy()) {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("shot fix-from-verify: chain {criterion}: {e}");
                            return ExitCode::from(2);
                        }
                    }
                } else {
                    current_source.clone()
                };
                steps_out.push(serde_json::json!({
                    "criterion": criterion,
                    "instruction": instr,
                    "provider": outcome.provider,
                    "request_hash": outcome.request_hash,
                    "cached": outcome.cached,
                    "cost_estimate_usd": outcome.cost_estimate_usd,
                    "image_path": img_path,
                }));
                final_path = Some(img_path);
                current_source = next_source;
            }
            Err(e) => {
                eprintln!("shot fix-from-verify: step '{criterion}' failed: {e}");
                return ExitCode::from(2);
            }
        }
    }

    if let (Some(dest), Some(src)) = (out.as_ref(), final_path.as_ref()) {
        if src.exists() {
            if let Err(e) = std::fs::copy(src, dest) {
                eprintln!("copy {} → {}: {e}", src.display(), dest.display());
                return ExitCode::from(2);
            }
        }
    }

    let payload = serde_json::json!({
        "mode": if dry_run { "dry-run" } else { "live" },
        "input": input,
        "steps": steps_out,
        "step_count": instructions.len(),
        "final_image": final_path,
        "total_cost_estimate_usd": total_cost,
    });
    // Reference the type to keep the import live even in dry-run.
    let _ = std::marker::PhantomData::<VisionVerifyResult>;
    let formatted = if pretty {
        serde_json::to_string_pretty(&payload)
    } else {
        serde_json::to_string(&payload)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );
    ExitCode::SUCCESS
}

/// Argument bundle for `run_shot_insert_into_scene`. Keeps the handler
/// signature manageable — twelve knobs all surface through the CLI.
struct InsertIntoSceneArgs {
    product: String,
    scene: String,
    threshold: f32,
    strict_identity: bool,
    seed: Option<u64>,
    backend: String,
    identity_backend: String,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
}

/// Literal instruction the wb-j1ef.2 spike found effective. Do not
/// re-engineer this — the phrasing about LEFT/RIGHT halves and "output
/// only the merged scene without the side-by-side layout" is load-
/// bearing.
const INSERT_INTO_SCENE_INSTRUCTION: &str = "merge these two reference images: take the product from the LEFT half and place it naturally into the scene from the RIGHT half, matching the right-half's lighting direction, color temperature, and shadow geometry; output only the merged scene without the side-by-side layout, leave the right-half scene composition unchanged";

/// Cap on `--strict-identity` re-rolls.
const INSERT_INTO_SCENE_MAX_RETRIES: u32 = 3;

fn run_shot_insert_into_scene(a: InsertIntoSceneArgs) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalClipSimilarityAdapter, FalKontextMaxAdapter};
    use gamut::backends::image::{
        IdentityCheckRequest, IdentitySimilarityBackend, InstructionEditBackend,
        InstructionEditRequest,
    };
    use gamut::backends::roboflow::RoboflowClipAdapter;
    use gamut::backends::{fal::RoboflowClient, BackendError, RunMode};
    use gamut::image_analysis::concat::concat_horizontal;

    if a.backend != "fal-flux-kontext-max" {
        eprintln!(
            "unknown --backend '{}', want fal-flux-kontext-max",
            a.backend
        );
        return ExitCode::from(3);
    }
    if a.identity_backend != "roboflow-clip" && a.identity_backend != "fal-clip-similarity" {
        eprintln!(
            "unknown --identity-backend '{}', want roboflow-clip|fal-clip-similarity",
            a.identity_backend
        );
        return ExitCode::from(3);
    }

    let product_local = match resolve_local_path(&a.product) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("shot insert-into-scene --product: {e}");
            return ExitCode::from(2);
        }
    };
    let scene_local = match resolve_local_path(&a.scene) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("shot insert-into-scene --scene: {e}");
            return ExitCode::from(2);
        }
    };

    let concat_dir = a.cache.join("insert-into-scene");
    if let Err(e) = std::fs::create_dir_all(&concat_dir) {
        eprintln!("shot insert-into-scene: prepare cache dir: {e}");
        return ExitCode::from(2);
    }
    let concat_name = format!(
        "concat-{}.png",
        short_digest(&format!("{}|{}", product_local.display(), scene_local.display()))
    );
    let concat_path = concat_dir.join(concat_name);
    let concat_out = match concat_horizontal(&product_local, &scene_local, &concat_path) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("shot insert-into-scene: concat: {e}");
            return ExitCode::from(2);
        }
    };

    let concat_url = match image_arg_to_url(concat_path.to_str().unwrap_or("")) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("shot insert-into-scene: encode concat: {e}");
            return ExitCode::from(2);
        }
    };
    let product_url = match image_arg_to_url(&a.product) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("shot insert-into-scene --product: {e}");
            return ExitCode::from(2);
        }
    };

    let mode = if a.dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live {
            max_cost_usd: a.max_cost,
        }
    };

    let client = if a.dry_run {
        FalClient::with_key("dry-run", &a.cache)
    } else {
        match FalClient::from_env(&a.cache) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("backend fal-flux-kontext-max: {e}");
                if let BackendError::MissingCredential(name) = &e {
                    eprintln!("set {name} or pass --dry-run to preview.");
                }
                return ExitCode::from(2);
            }
        }
    };
    let kontext = FalKontextMaxAdapter::new(client);

    let identity_adapter: Option<Box<dyn IdentitySimilarityBackend>> = if a.dry_run {
        None
    } else {
        match a.identity_backend.as_str() {
            "roboflow-clip" => {
                let rf_client = match RoboflowClient::from_env(&a.cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend roboflow-clip: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} to enable the identity gate or pass --dry-run.");
                        }
                        return ExitCode::from(2);
                    }
                };
                Some(Box::new(RoboflowClipAdapter::new(rf_client)))
            }
            "fal-clip-similarity" => {
                let fal_client = match FalClient::from_env(&a.cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend fal-clip-similarity: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} to enable the identity gate or pass --dry-run.");
                        }
                        return ExitCode::from(2);
                    }
                };
                Some(Box::new(FalClipSimilarityAdapter::new(fal_client)))
            }
            _ => unreachable!(),
        }
    };

    let mut req = InstructionEditRequest::new(concat_url, INSERT_INTO_SCENE_INSTRUCTION);
    req.seed = a.seed;

    let max_attempts = if a.strict_identity {
        INSERT_INTO_SCENE_MAX_RETRIES
    } else {
        1
    };
    let mut attempts: Vec<serde_json::Value> = Vec::new();
    let mut last_outcome = None;
    let mut last_identity = None;
    let mut accepted = false;

    for attempt in 0..max_attempts {
        if attempt > 0 {
            req.seed = Some(a.seed.unwrap_or(0).wrapping_add(attempt as u64));
        }
        let outcome = match kontext.instruction_edit(&req, mode) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("shot insert-into-scene: {e}");
                return ExitCode::from(2);
            }
        };

        let mut identity_payload: Option<serde_json::Value> = None;
        let mut identity_passed = true;
        if let Some(adapter) = identity_adapter.as_ref() {
            if outcome.response.image_bytes > 0 {
                let candidate_url = match image_arg_to_url(
                    outcome.response.image_path.to_str().unwrap_or(""),
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("shot insert-into-scene: encode merged: {e}");
                        return ExitCode::from(2);
                    }
                };
                let id_req =
                    IdentityCheckRequest::new(product_url.clone(), candidate_url);
                match adapter.check(&id_req, a.threshold, mode) {
                    Ok(id_outcome) => {
                        identity_passed = id_outcome.response.passes_threshold;
                        identity_payload = Some(serde_json::json!({
                            "provider": id_outcome.provider,
                            "similarity": id_outcome.response.similarity,
                            "passes_threshold": id_outcome.response.passes_threshold,
                            "threshold": id_outcome.response.threshold,
                            "cost_estimate_usd": id_outcome.cost_estimate_usd,
                        }));
                        last_identity = identity_payload.clone();
                    }
                    Err(e) => {
                        if a.strict_identity {
                            eprintln!("shot insert-into-scene: identity gate: {e}");
                            return ExitCode::from(2);
                        }
                        eprintln!(
                            "shot insert-into-scene: identity gate skipped — {e}"
                        );
                        identity_payload = Some(serde_json::json!({
                            "skipped": true,
                            "reason": e.to_string(),
                        }));
                        last_identity = identity_payload.clone();
                    }
                }
            }
        }

        attempts.push(serde_json::json!({
            "attempt": attempt + 1,
            "seed": req.seed,
            "kontext": {
                "provider": outcome.provider,
                "request_hash": outcome.request_hash,
                "cached": outcome.cached,
                "cost_estimate_usd": outcome.cost_estimate_usd,
                "image_path": outcome.response.image_path,
                "width": outcome.response.width,
                "height": outcome.response.height,
            },
            "identity": identity_payload,
        }));

        last_outcome = Some(outcome);
        if identity_passed {
            accepted = true;
            break;
        }
        if !a.strict_identity {
            break;
        }
    }

    let outcome = match last_outcome {
        Some(o) => o,
        None => {
            eprintln!("shot insert-into-scene: no Kontext attempt ran");
            return ExitCode::from(2);
        }
    };

    if let Some(dest) = a.out.as_ref() {
        if outcome.response.image_bytes > 0 {
            if let Err(e) = std::fs::copy(&outcome.response.image_path, dest) {
                eprintln!(
                    "copy {} → {}: {e}",
                    outcome.response.image_path.display(),
                    dest.display()
                );
                return ExitCode::from(2);
            }
        }
    }

    let identity_warning = !accepted && last_identity.is_some();
    if identity_warning {
        eprintln!(
            "shot insert-into-scene: identity drift — similarity below threshold {:.2}",
            a.threshold
        );
    }

    let payload = serde_json::json!({
        "mode": outcome.mode,
        "provider": outcome.provider,
        "instruction": INSERT_INTO_SCENE_INSTRUCTION,
        "concat": {
            "path": concat_out.path,
            "width": concat_out.width,
            "height": concat_out.height,
            "left_width": concat_out.left_width,
            "right_width": concat_out.right_width,
        },
        "attempts": attempts,
        "accepted": accepted,
        "identity": last_identity,
        "result": outcome.response,
        "cost_estimate_usd": outcome.cost_estimate_usd,
        "strict_identity": a.strict_identity,
        "threshold": a.threshold,
    });
    let formatted = if a.pretty {
        serde_json::to_string_pretty(&payload)
    } else {
        serde_json::to_string(&payload)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );

    if a.strict_identity && !accepted {
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn resolve_local_path(arg: &str) -> Result<PathBuf, String> {
    if arg.is_empty() {
        return Err("argument is empty".into());
    }
    if arg.starts_with("http://") || arg.starts_with("https://") || arg.starts_with("data:") {
        return Err(format!(
            "URL inputs not supported for the concat step — pass a local file path, got {arg}"
        ));
    }
    let p = PathBuf::from(arg);
    if !p.exists() {
        return Err(format!("file does not exist: {}", p.display()));
    }
    Ok(p)
}

fn short_digest(s: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Parse `Finding`s out of a verify-shot report. Accepts both the
/// top-level `VisionVerifyResult` JSON and the wrapper shape emitted by
/// `gamut image verify-shot` (which nests the result under a `result`
/// key alongside `mode`, `provider`, etc).
fn parse_verify_findings(raw: &str) -> Result<Vec<gamut::backends::image::Finding>, String> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let candidate = v
        .get("findings")
        .or_else(|| v.get("result").and_then(|r| r.get("findings")))
        .ok_or_else(|| "no `findings` array in report".to_string())?;
    serde_json::from_value(candidate.clone()).map_err(|e| e.to_string())
}

/// Parse a `"X,Y,W,H"` bbox string into a `[u32; 4]`.
fn parse_bbox(s: &str) -> Result<[u32; 4], String> {
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(format!("expected X,Y,W,H (4 fields), got {}", parts.len()));
    }
    let mut out = [0u32; 4];
    for (i, p) in parts.iter().enumerate() {
        out[i] = p
            .parse()
            .map_err(|e| format!("field {i} '{p}' is not a u32: {e}"))?;
    }
    Ok(out)
}

/// Resolve source image dimensions for a region hint. Reads the image
/// file when `input` is a local path; otherwise relies on
/// `--image-w` / `--image-h`.
fn resolve_image_dims(
    input: &str,
    image_w: Option<u32>,
    image_h: Option<u32>,
) -> Result<(u32, u32), String> {
    if let (Some(w), Some(h)) = (image_w, image_h) {
        return Ok((w, h));
    }
    if input.starts_with("http://") || input.starts_with("https://") || input.starts_with("data:") {
        return Err("remote/data URL input — pass --image-w and --image-h".into());
    }
    let dyn_img = image::open(input).map_err(|e| format!("read {input}: {e}"))?;
    Ok((dyn_img.width(), dyn_img.height()))
}

fn serialize_search(
    result: Result<
        gamut::backends::BackendCallOutcome<gamut::backends::stock::StockSearchResult>,
        gamut::backends::BackendError,
    >,
) -> Result<serde_json::Value, gamut::backends::BackendError> {
    result.map(|outcome| {
        serde_json::json!({
            "mode": outcome.mode,
            "provider": outcome.provider,
            "request_hash": outcome.request_hash,
            "cached": outcome.cached,
            "cost_estimate_usd": outcome.cost_estimate_usd,
            "result": outcome.response,
        })
    })
}

fn run_continuity(op: ContinuityOp) -> ExitCode {
    use gamut::grammar::{check_continuity, CutSeverity};
    match op {
        ContinuityOp::Check { storyboard, json } => {
            let src = match std::fs::read_to_string(&storyboard) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("read {}: {e}", storyboard.display());
                    return ExitCode::from(2);
                }
            };
            let sb: gamut::storyboard::Storyboard = match serde_json::from_str(&src) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("parse {}: {e}", storyboard.display());
                    return ExitCode::from(2);
                }
            };
            let report = check_continuity(&sb);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                for f in &report.findings {
                    let prefix = match f.level {
                        CutSeverity::Error => "ERROR",
                        CutSeverity::Warning => "WARN ",
                        CutSeverity::Info => "INFO ",
                    };
                    println!(
                        "{prefix}  [cut {} · {} → {}] {:?}: {}",
                        f.cut_index, f.from_shot, f.into_shot, f.rule, f.message
                    );
                }
                println!();
                if report.ok && report.warnings == 0 {
                    println!(
                        "✓ continuity clean across {} cut(s)",
                        report.cuts_examined
                    );
                } else if report.ok {
                    println!(
                        "◐ {} warning(s) across {} cut(s)",
                        report.warnings, report.cuts_examined
                    );
                } else {
                    println!(
                        "✗ {} error(s), {} warning(s) across {} cut(s)",
                        report.errors, report.warnings, report.cuts_examined
                    );
                }
            }
            if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
    }
}

fn run_transitions(op: TransitionsOp) -> ExitCode {
    use gamut::grammar::classify_transitions;
    match op {
        TransitionsOp::Classify {
            screenplay,
            velocity,
            pretty,
            out,
        } => {
            let src = match std::fs::read_to_string(&screenplay) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("read {}: {e}", screenplay.display());
                    return ExitCode::from(2);
                }
            };
            let s = match fountain::parse(&src) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("parse {}: {e}", screenplay.display());
                    return ExitCode::from(2);
                }
            };
            let v: gamut::velocity::VelocityProfile = match std::fs::read_to_string(&velocity)
                .map_err(|e| format!("read {}: {e}", velocity.display()))
                .and_then(|s| serde_json::from_str(&s).map_err(|e| format!("parse velocity: {e}")))
            {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let classification = classify_transitions(
                &s,
                &v,
                screenplay.display().to_string(),
                velocity.display().to_string(),
            );
            let json = if pretty {
                serde_json::to_string_pretty(&classification)
            } else {
                serde_json::to_string(&classification)
            };
            match (json, out) {
                (Ok(j), Some(p)) => {
                    if let Err(e) = std::fs::write(&p, j) {
                        eprintln!("write {}: {e}", p.display());
                        return ExitCode::from(2);
                    }
                    eprintln!(
                        "wrote {} — {} transition(s) classified",
                        p.display(),
                        classification.transitions.len()
                    );
                    ExitCode::SUCCESS
                }
                (Ok(j), None) => {
                    println!("{j}");
                    ExitCode::SUCCESS
                }
                (Err(e), _) => {
                    eprintln!("serialize: {e}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

fn run_storyboard(op: StoryboardOp) -> ExitCode {
    use gamut::storyboard::{
        plan_from_screenplay_with_onsets, verify_storyboard, StoryboardLevel,
    };
    match op {
        StoryboardOp::Plan {
            screenplay,
            velocity,
            fps,
            resolution,
            aspect,
            pretty,
            out,
            onsets,
            no_snap,
        } => {
            let src = match std::fs::read_to_string(&screenplay) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("read {}: {e}", screenplay.display());
                    return ExitCode::from(2);
                }
            };
            let s = match fountain::parse(&src) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("parse {}: {e}", screenplay.display());
                    return ExitCode::from(2);
                }
            };
            let v: gamut::velocity::VelocityProfile = match std::fs::read_to_string(&velocity)
                .map_err(|e| format!("read {}: {e}", velocity.display()))
                .and_then(|s| serde_json::from_str(&s).map_err(|e| format!("parse velocity: {e}")))
            {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let res = match aspect.as_deref() {
                Some(a) => match gamut::aspect::AspectRatio::parse(a) {
                    Some(ar) => {
                        let (w, h) = ar.dimensions(720);
                        [w, h]
                    }
                    None => {
                        eprintln!(
                            "invalid --aspect '{a}', want one of 16:9|9:16|1:1|4:5|21:9"
                        );
                        return ExitCode::from(3);
                    }
                },
                None => match parse_resolution(&resolution) {
                    Some(r) => r,
                    None => {
                        eprintln!("invalid --resolution '{resolution}', want WxH");
                        return ExitCode::from(3);
                    }
                },
            };
            let onset_times: Option<Vec<f32>> = match (&onsets, no_snap) {
                (Some(path), false) => {
                    match gamut::audio::DecodedAudio::decode(path) {
                        Ok(audio) => {
                            let onset_ms = gamut::query::beat::detect_onsets_interleaved(
                                &audio.samples,
                                audio.sample_rate,
                            );
                            Some(onset_ms.iter().map(|&m| m as f32 / 1000.0).collect())
                        }
                        Err(e) => {
                            eprintln!("decode {}: {e}", path.display());
                            return ExitCode::from(2);
                        }
                    }
                }
                _ => None,
            };
            let sb = plan_from_screenplay_with_onsets(
                &s,
                &v,
                screenplay.display().to_string(),
                velocity.display().to_string(),
                fps,
                res,
                onset_times.as_deref(),
            );
            let json = if pretty {
                serde_json::to_string_pretty(&sb)
            } else {
                serde_json::to_string(&sb)
            };
            match (json, out) {
                (Ok(j), Some(p)) => {
                    if let Err(e) = std::fs::write(&p, j) {
                        eprintln!("write {}: {e}", p.display());
                        return ExitCode::from(2);
                    }
                    eprintln!(
                        "wrote {} — {} scenes, {} shots, {:.1}s",
                        p.display(),
                        sb.scenes.len(),
                        sb.shots.len(),
                        sb.duration_secs,
                    );
                    ExitCode::SUCCESS
                }
                (Ok(j), None) => {
                    println!("{j}");
                    ExitCode::SUCCESS
                }
                (Err(e), _) => {
                    eprintln!("serialize: {e}");
                    ExitCode::from(2)
                }
            }
        }
        StoryboardOp::Verify { storyboard, json } => {
            let src = match std::fs::read_to_string(&storyboard) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("read {}: {e}", storyboard.display());
                    return ExitCode::from(2);
                }
            };
            let sb: gamut::storyboard::Storyboard = match serde_json::from_str(&src) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("parse {}: {e}", storyboard.display());
                    return ExitCode::from(2);
                }
            };
            let findings = verify_storyboard(&sb);
            let mut errors = 0usize;
            let mut warnings = 0usize;
            for f in &findings {
                match f.level {
                    StoryboardLevel::Error => errors += 1,
                    StoryboardLevel::Warning => warnings += 1,
                }
            }
            if json {
                let report = serde_json::json!({
                    "ok": errors == 0,
                    "errors": errors,
                    "warnings": warnings,
                    "findings": findings,
                });
                println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            } else {
                for f in &findings {
                    let prefix = match f.level {
                        StoryboardLevel::Error => "ERROR",
                        StoryboardLevel::Warning => "WARN ",
                    };
                    println!("{prefix}  [{}] {}", f.origin, f.message);
                }
                println!();
                if findings.is_empty() {
                    println!("✓ clean: 0 errors, 0 warnings");
                } else if errors == 0 {
                    println!("◐ {} warning(s), 0 errors", warnings);
                } else {
                    println!("✗ {} error(s), {} warning(s)", errors, warnings);
                }
            }
            if errors > 0 {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        StoryboardOp::HeroPanels {
            storyboard,
            out,
            backend,
            refs,
            layout,
            image_size,
            seed,
            dry_run,
            max_cost,
            cache,
            pretty,
        } => run_storyboard_hero_panels(
            storyboard, out, backend, refs, layout, image_size, seed, dry_run, max_cost, cache,
            pretty,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_storyboard_hero_panels(
    storyboard: PathBuf,
    out: PathBuf,
    backend: String,
    refs: Vec<String>,
    layout: String,
    image_size: Option<String>,
    seed: Option<u64>,
    dry_run: bool,
    max_cost: f32,
    cache: PathBuf,
    pretty: bool,
) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalNanoBananaProEditAdapter, FalSeedreamEditAdapter};
    use gamut::backends::image::{RefConditionedImgGenBackend, RefConditionedImgRequest};
    use gamut::backends::{BackendError, RunMode};
    use gamut::storyboard::{
        build_manifest, compose_prompt, pick_hero_shots, split_composite, PanelLayout,
    };

    let layout = match PanelLayout::parse(&layout) {
        Some(l) => l,
        None => {
            eprintln!("invalid --layout '{layout}', want 1x4 | 2x2");
            return ExitCode::from(3);
        }
    };
    let src = match std::fs::read_to_string(&storyboard) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("read {}: {e}", storyboard.display());
            return ExitCode::from(2);
        }
    };
    let sb: gamut::storyboard::Storyboard = match serde_json::from_str(&src) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("parse {}: {e}", storyboard.display());
            return ExitCode::from(2);
        }
    };
    let picked = pick_hero_shots(&sb, layout.cell_count());
    if picked.is_empty() {
        eprintln!("storyboard has zero shots; nothing to pre-gen");
        return ExitCode::from(3);
    }
    let prompt = compose_prompt(layout, &picked);

    let refs: Vec<String> = refs.into_iter().filter(|s| !s.trim().is_empty()).collect();
    if let Some(bad) = refs.iter().find(|u| {
        let lo = u.to_ascii_lowercase();
        !(lo.starts_with("http://") || lo.starts_with("https://"))
    }) {
        eprintln!("--refs entry is not an http(s) URL: {bad}");
        return ExitCode::from(3);
    }

    let resolved_backend = match backend.as_str() {
        "seedream" => "fal-seedream-v45-edit",
        "nano-banana-pro" | "nbp" => "fal-nano-banana-pro-edit",
        other => other,
    };
    let max_refs = match resolved_backend {
        "fal-nano-banana-pro-edit" => gamut::backends::fal::nano_banana_pro::MAX_REF_IMAGES,
        _ => gamut::backends::fal::seedream::MAX_REF_IMAGES,
    };
    if refs.len() > max_refs {
        eprintln!(
            "--refs has {} entries, max {} for backend '{}'",
            refs.len(),
            max_refs,
            resolved_backend
        );
        return ExitCode::from(3);
    }

    let mut req = RefConditionedImgRequest::new(prompt.clone(), refs.clone());
    req.image_size = image_size.unwrap_or_else(|| layout.image_size_hint().to_string());
    req.seed = seed;
    let mode = if dry_run {
        RunMode::DryRun
    } else {
        RunMode::Live { max_cost_usd: max_cost }
    };

    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("mkdir {}: {e}", out.display());
        return ExitCode::from(2);
    }

    let outcome = match resolved_backend {
        "fal-seedream-v45-edit" => {
            let client = if dry_run {
                FalClient::with_key("dry-run", &cache)
            } else {
                match FalClient::from_env(&cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend fal-seedream-v45-edit: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} or pass --dry-run to preview.");
                        }
                        return ExitCode::from(2);
                    }
                }
            };
            let adapter = FalSeedreamEditAdapter::new(client);
            eprintln!(
                "hero-panels: backend=fal-seedream-v45-edit panels={} refs={} est=${:.4}",
                picked.len(),
                req.image_urls.len(),
                adapter.estimate_cost(&req).cost_usd
            );
            adapter.generate(&req, mode)
        }
        "fal-nano-banana-pro-edit" => {
            let client = if dry_run {
                FalClient::with_key("dry-run", &cache)
            } else {
                match FalClient::from_env(&cache) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("backend fal-nano-banana-pro-edit: {e}");
                        if let BackendError::MissingCredential(name) = &e {
                            eprintln!("set {name} or pass --dry-run to preview.");
                        }
                        return ExitCode::from(2);
                    }
                }
            };
            let adapter = FalNanoBananaProEditAdapter::new(client);
            eprintln!(
                "hero-panels: backend=fal-nano-banana-pro-edit panels={} refs={} est=${:.4}",
                picked.len(),
                req.image_urls.len(),
                adapter.estimate_cost(&req).cost_usd
            );
            adapter.generate(&req, mode)
        }
        other => {
            eprintln!(
                "unknown --backend '{other}', want one of: \
                 seedream | fal-seedream-v45-edit | nano-banana-pro | fal-nano-banana-pro-edit"
            );
            return ExitCode::from(3);
        }
    };

    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            eprintln!("storyboard hero-panels: {e}");
            return ExitCode::from(2);
        }
    };

    if dry_run || outcome.response.image_bytes == 0 {
        let payload = serde_json::json!({
            "mode": outcome.mode,
            "provider": outcome.provider,
            "request_hash": outcome.request_hash,
            "cached": outcome.cached,
            "cost_estimate_usd": outcome.cost_estimate_usd,
            "composite_prompt": prompt,
            "panel_count": picked.len(),
            "layout": layout,
        });
        let formatted = if pretty {
            serde_json::to_string_pretty(&payload)
        } else {
            serde_json::to_string(&payload)
        };
        println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
        return ExitCode::SUCCESS;
    }

    let composite_dest = out.join("composite.png");
    if let Err(e) = std::fs::copy(&outcome.response.image_path, &composite_dest) {
        eprintln!(
            "copy {} → {}: {e}",
            outcome.response.image_path.display(),
            composite_dest.display()
        );
        return ExitCode::from(2);
    }

    let panel_paths = match split_composite(&composite_dest, &out, layout, picked.len()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("split composite: {e}");
            return ExitCode::from(2);
        }
    };
    let manifest = build_manifest(layout, composite_dest.clone(), &picked, panel_paths);
    let manifest_path = out.join("panels.json");
    let manifest_json = if pretty {
        serde_json::to_string_pretty(&manifest)
    } else {
        serde_json::to_string(&manifest)
    };
    let manifest_json = match manifest_json {
        Ok(j) => j,
        Err(e) => {
            eprintln!("serialize panels.json: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = std::fs::write(&manifest_path, &manifest_json) {
        eprintln!("write {}: {e}", manifest_path.display());
        return ExitCode::from(2);
    }

    eprintln!(
        "wrote {} ({} panels) + {}",
        composite_dest.display(),
        manifest.panels.len(),
        manifest_path.display(),
    );

    let payload = serde_json::json!({
        "mode": outcome.mode,
        "provider": outcome.provider,
        "request_hash": outcome.request_hash,
        "cached": outcome.cached,
        "cost_estimate_usd": outcome.cost_estimate_usd,
        "composite": composite_dest,
        "manifest": manifest_path,
        "panel_count": manifest.panels.len(),
        "layout": layout,
    });
    let formatted = if pretty {
        serde_json::to_string_pretty(&payload)
    } else {
        serde_json::to_string(&payload)
    };
    println!("{}", formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#)));
    ExitCode::SUCCESS
}

fn parse_resolution(s: &str) -> Option<[u32; 2]> {
    let (w, h) = s.split_once('x')?;
    Some([w.trim().parse().ok()?, h.trim().parse().ok()?])
}

fn run_velocity(op: VelocityOp) -> ExitCode {
    use gamut::velocity::{
        detect_onsets_ms, onsets_to_edl, propose_from_screenplay, render_curve_svg,
        validate_against_bpm,
    };
    match op {
        VelocityOp::Propose { screenplay, out, pretty } => {
            let src = match std::fs::read_to_string(&screenplay) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("read {}: {e}", screenplay.display());
                    return ExitCode::from(2);
                }
            };
            let s = match fountain::parse(&src) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("parse {}: {e}", screenplay.display());
                    return ExitCode::from(2);
                }
            };
            let profile = propose_from_screenplay(&s);
            let json = if pretty {
                serde_json::to_string_pretty(&profile)
            } else {
                serde_json::to_string(&profile)
            };
            match (json, out) {
                (Ok(j), Some(p)) => {
                    if let Err(e) = std::fs::write(&p, j) {
                        eprintln!("write {}: {e}", p.display());
                        return ExitCode::from(2);
                    }
                    eprintln!("wrote {}", p.display());
                    ExitCode::SUCCESS
                }
                (Ok(j), None) => {
                    println!("{j}");
                    ExitCode::SUCCESS
                }
                (Err(e), _) => {
                    eprintln!("serialize: {e}");
                    ExitCode::from(2)
                }
            }
        }
        VelocityOp::Validate { profile, against, tolerance, window, pretty, fps, no_emit_edl } => {
            let p = match read_profile(&profile) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("load profile: {e}");
                    return ExitCode::from(2);
                }
            };
            let report = match validate_against_bpm(&p, &against, tolerance, window) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("validate: {e}");
                    return ExitCode::from(2);
                }
            };
            let json = if pretty {
                serde_json::to_string_pretty(&report).unwrap_or_default()
            } else {
                serde_json::to_string(&report).unwrap_or_default()
            };
            println!("{json}");

            if !no_emit_edl && !report.detected_onsets_ms.is_empty() {
                let duration_ms = (p.duration_secs * 1000.0) as u32;
                let edl = onsets_to_edl(
                    &report.detected_onsets_ms,
                    fps,
                    "gamut-cuts",
                    Some(duration_ms),
                );
                let edl_path = sibling_edl_path(&against);
                if let Err(e) = std::fs::write(&edl_path, edl) {
                    eprintln!("write {}: {e}", edl_path.display());
                } else {
                    eprintln!("wrote {}", edl_path.display());
                }
            }

            if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        VelocityOp::OnsetsToEdl { music, fps, format, out } => {
            if format != "edl" {
                eprintln!(
                    "format `{format}` not implemented yet; only `edl` is supported. \
                     File a follow-up for fcpxml / premiere-marker-csv."
                );
                return ExitCode::from(2);
            }
            let onsets = match detect_onsets_ms(&music) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("detect onsets: {e}");
                    return ExitCode::from(2);
                }
            };
            let edl = onsets_to_edl(&onsets, fps, "gamut-cuts", None);
            match out {
                Some(p) => {
                    if let Err(e) = std::fs::write(&p, edl) {
                        eprintln!("write {}: {e}", p.display());
                        return ExitCode::from(2);
                    }
                    eprintln!("wrote {} ({} onsets)", p.display(), onsets.len());
                }
                None => println!("{edl}"),
            }
            ExitCode::SUCCESS
        }
        VelocityOp::RenderCurve { profile, overlay, out } => {
            let p = match read_profile(&profile) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("load profile: {e}");
                    return ExitCode::from(2);
                }
            };
            let overlay_report = match overlay.as_ref() {
                Some(path) => match std::fs::read_to_string(path).and_then(|s| {
                    serde_json::from_str(&s).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(r) => Some(r),
                    Err(e) => {
                        eprintln!("load overlay {}: {e}", path.display());
                        return ExitCode::from(2);
                    }
                },
                None => None,
            };
            let svg = render_curve_svg(&p, overlay_report.as_ref());
            match out {
                Some(p) => {
                    if let Err(e) = std::fs::write(&p, svg) {
                        eprintln!("write {}: {e}", p.display());
                        return ExitCode::from(2);
                    }
                    eprintln!("wrote {}", p.display());
                }
                None => println!("{svg}"),
            }
            ExitCode::SUCCESS
        }
    }
}

fn read_profile(path: &PathBuf) -> Result<gamut::velocity::VelocityProfile, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_str(&src).map_err(|e| format!("parse {}: {e}", path.display()))
}

fn sibling_edl_path(audio: &Path) -> PathBuf {
    let mut p = audio.to_path_buf();
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("velocity")
        .to_owned();
    p.set_file_name(format!("{stem}.cuts.edl"));
    p
}

fn run_screenplay_parse(path: PathBuf, pretty: bool, out: Option<PathBuf>) -> ExitCode {
    let src = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("read {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let screenplay = match fountain::parse(&src) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("parse {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };
    let json = if pretty {
        serde_json::to_string_pretty(&screenplay)
    } else {
        serde_json::to_string(&screenplay)
    };
    match (json, out) {
        (Ok(s), Some(p)) => {
            if let Err(e) = std::fs::write(&p, &s) {
                eprintln!("write {}: {e}", p.display());
                return ExitCode::from(2);
            }
            eprintln!("wrote {}", p.display());
            ExitCode::SUCCESS
        }
        (Ok(s), None) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        (Err(e), _) => {
            eprintln!("serialize: {e}");
            ExitCode::from(2)
        }
    }
}

fn run_render(comp_path: PathBuf, out: Option<PathBuf>, c2pa_opts: RenderC2paOpts) -> ExitCode {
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

    let stats = match render_composition(&comp, &root_dir, &out_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("render failed: {e}");
            return ExitCode::from(2);
        }
    };
    let wav_bit = if stats.wav_bytes > 0 {
        format!(", {} bytes wav", stats.wav_bytes)
    } else {
        String::new()
    };
    println!(
        "done: {} frames, {} bytes mp4{}, {} ms",
        stats.video_frames, stats.mp4_bytes, wav_bit, stats.elapsed_ms,
    );

    if !c2pa_opts.sign {
        return ExitCode::SUCCESS;
    }
    // Sign in place: write to a sibling `.signed.mp4`, then atomically swap.
    // Two-step avoids losing the unsigned file if signing fails halfway.
    let signed_tmp = out_path.with_extension("signed.mp4");
    let cache_root = c2pa_opts
        .cache_root
        .unwrap_or_else(|| root_dir.join(".gamut-cache"));
    let cache_opt = if cache_root.exists() {
        Some(cache_root.as_path())
    } else {
        None
    };
    let key = match load_signing_key(
        c2pa_opts.signing_cert.as_deref(),
        c2pa_opts.signing_key.as_deref(),
    ) {
        Ok(k) => k,
        Err(code) => return code,
    };
    let auto_title = c2pa_opts.title.unwrap_or_else(|| {
        comp_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("gamut export")
            .to_string()
    });
    match gamut::c2pa_credentials::sign_mp4(
        &comp,
        cache_opt,
        Some(auto_title.as_str()),
        c2pa_opts.author.as_deref(),
        &out_path,
        &signed_tmp,
        key,
    ) {
        Ok(report) => {
            if let Err(e) = std::fs::rename(&signed_tmp, &out_path) {
                eprintln!("c2pa: rename signed mp4 failed: {e}");
                return ExitCode::from(2);
            }
            println!("c2pa: {}", report.summary);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("c2pa sign failed (unsigned mp4 left at {}): {e}", out_path.display());
            let _ = std::fs::remove_file(&signed_tmp);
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
    NoOverlap {
        ok: bool,
        overlaps: Vec<OverlapPair>,
        exec_ms: u128,
    },
    ColorAt {
        ok: bool,
        x: i32,
        y: i32,
        color: Option<[u8; 4]>,
        hex: Option<String>,
        exec_ms: u128,
    },
    ColorIn {
        ok: bool,
        selector: String,
        mean: Option<[u8; 4]>,
        delta_e: Option<f32>,
        target: String,
        max_de: f32,
        exec_ms: u128,
    },
    Contrast {
        ok: bool,
        selector: String,
        ratio: Option<f32>,
        threshold: f32,
        exec_ms: u128,
    },
    Banding {
        ok: bool,
        unique_colors: usize,
        sampled_rows: u32,
        diversity: f32,
        exec_ms: u128,
    },
    OnBeat {
        ok: bool,
        aligned: usize,
        total: usize,
        worst_delta_ms: u32,
        failed: Vec<String>,
        tolerance_ms: u32,
        onset_count: usize,
        events: Vec<ScoredEvent>,
        exec_ms: u128,
    },
    TextVisible {
        ok: bool,
        expected: String,
        detected: Option<String>,
        edit_distance: Option<u32>,
        tolerance: u32,
        selector: Option<String>,
        error: Option<String>,
        exec_ms: u128,
    },
    Snapshot {
        node_count: usize,
        exec_ms: u128,
    },
}

struct QueryArgs {
    comp: PathBuf,
    at: String,
    bbox: Option<String>,
    visible: Option<String>,
    safe_sel: Option<String>,
    inset: f32,
    xform_sel: Option<String>,
    no_overlap: bool,
    color_at: Option<String>,
    color_in: Option<String>,
    max_de: f32,
    contrast: Option<String>,
    contrast_threshold: f32,
    banding: Option<String>,
    on_beat: Option<PathBuf>,
    tolerance_ms: u32,
    text_visible: Option<String>,
    text_in: Option<String>,
    text_tolerance: u32,
    snapshot: bool,
}

#[derive(Serialize)]
struct QuerySummary {
    passed: usize,
    failed: usize,
    total_ms: u128,
}

fn run_query(args: QueryArgs) -> ExitCode {
    let total_start = Instant::now();

    let (comp, root_dir) = match Composition::from_json_path(&args.comp) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error loading {}: {e}", args.comp.display());
            return ExitCode::from(3);
        }
    };

    let t_secs = if args.at.is_empty() {
        (comp.duration_frames as f32 / comp.fps as f32) / 2.0
    } else {
        match parse_time(&args.at, comp.fps) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("invalid --at: {e}");
                return ExitCode::from(3);
            }
        }
    };

    let any_query = args.bbox.is_some()
        || args.visible.is_some()
        || args.safe_sel.is_some()
        || args.xform_sel.is_some()
        || args.no_overlap
        || args.color_at.is_some()
        || args.color_in.is_some()
        || args.contrast.is_some()
        || args.banding.is_some()
        || args.on_beat.is_some()
        || args.text_visible.is_some()
        || args.snapshot;
    if !any_query {
        eprintln!(
            "no query ops provided. one of: --bbox / --visible / --in-safe-area / \
             --transform-inherits / --color-at / --color-in / --contrast / --banding / \
             --on-beat / --snapshot"
        );
        return ExitCode::from(3);
    }

    // Build snapshot eagerly (cheap; no pixel render).
    let snap = FrameSnapshot::at(&comp, &root_dir, t_secs);
    // Render pixels only if a pixel-touching op was requested.
    let needs_pixels = args.color_at.is_some()
        || args.color_in.is_some()
        || args.contrast.is_some()
        || args.banding.is_some()
        || args.text_visible.is_some();
    let pixels: Option<FramePixels> = if needs_pixels {
        FramePixels::at(&comp, &root_dir, t_secs)
    } else {
        None
    };

    let mut entries: Vec<QueryEntry> = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;

    if let Some(sel) = args.bbox.as_deref() {
        let t = Instant::now();
        let r = bbox_of(&snap, sel);
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::Bbox {
            ok: r.ok,
            selector: r.selector,
            bbox: r.bbox,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(sel) = args.visible.as_deref() {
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
    if let Some(sel) = args.safe_sel.as_deref() {
        let t = Instant::now();
        let r = in_safe_area(&snap, sel, args.inset);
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
    if let Some(sel) = args.xform_sel.as_deref() {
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
    if args.no_overlap {
        let t = Instant::now();
        let r = no_overlap(&snap);
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::NoOverlap {
            ok: r.ok,
            overlaps: r.overlaps,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(xy) = args.color_at.as_deref() {
        let t = Instant::now();
        let (x, y) = match parse_xy(xy) {
            Some(p) => p,
            None => {
                eprintln!("invalid --color-at '{xy}', want 'x,y'");
                return ExitCode::from(3);
            }
        };
        let r = pixels
            .as_ref()
            .map(|p| color_at(p, x, y))
            .unwrap_or(gamut::query::ColorAtResult { ok: false, color: None, hex: None });
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::ColorAt {
            ok: r.ok,
            x,
            y,
            color: r.color,
            hex: r.hex,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(spec) = args.color_in.as_deref() {
        let t = Instant::now();
        let (sel, target) = match spec.split_once('=') {
            Some(p) => p,
            None => {
                eprintln!("invalid --color-in '{spec}', want '<selector>=#rrggbb'");
                return ExitCode::from(3);
            }
        };
        let r = pixels
            .as_ref()
            .map(|p| color_in(&snap, p, sel, target, args.max_de))
            .unwrap_or(gamut::query::ColorInResult {
                ok: false,
                selector: sel.to_string(),
                mean: None,
                delta_e: None,
                target: target.to_string(),
                max_de: args.max_de,
            });
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::ColorIn {
            ok: r.ok,
            selector: r.selector,
            mean: r.mean,
            delta_e: r.delta_e,
            target: r.target,
            max_de: r.max_de,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(sel) = args.contrast.as_deref() {
        let t = Instant::now();
        let r = pixels
            .as_ref()
            .map(|p| contrast(&snap, p, sel, args.contrast_threshold))
            .unwrap_or(gamut::query::ContrastResult {
                ok: false,
                selector: sel.to_string(),
                ratio: None,
                threshold: args.contrast_threshold,
            });
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::Contrast {
            ok: r.ok,
            selector: r.selector,
            ratio: r.ratio,
            threshold: r.threshold,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(rect) = args.banding.as_deref() {
        let t = Instant::now();
        let region = match parse_rect(rect) {
            Some(r) => r,
            None => {
                eprintln!("invalid --banding '{rect}', want 'x,y,w,h'");
                return ExitCode::from(3);
            }
        };
        let r = pixels
            .as_ref()
            .map(|p| banding(p, region))
            .unwrap_or(gamut::query::BandingResult {
                ok: true,
                unique_colors: 0,
                sampled_rows: 0,
                diversity: 1.0,
            });
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::Banding {
            ok: r.ok,
            unique_colors: r.unique_colors,
            sampled_rows: r.sampled_rows,
            diversity: r.diversity,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if let Some(audio) = args.on_beat.as_ref() {
        let t = Instant::now();
        let audio_path = if audio.is_absolute() {
            audio.clone()
        } else {
            // Resolve relative paths against the composition's root dir so
            // `--on-beat assets/music.mp3` works from any cwd.
            let resolved = root_dir.join(audio);
            if resolved.exists() {
                resolved
            } else {
                audio.clone()
            }
        };
        let events = events_from_composition(&comp);
        match on_beat(&audio_path, &events, args.tolerance_ms) {
            Ok(r) => {
                if r.ok { passed += 1 } else { failed += 1 }
                entries.push(QueryEntry::OnBeat {
                    ok: r.ok,
                    aligned: r.aligned,
                    total: r.total,
                    worst_delta_ms: r.worst_delta_ms,
                    failed: r.failed,
                    tolerance_ms: r.tolerance_ms,
                    onset_count: r.onset_count,
                    events: r.events,
                    exec_ms: t.elapsed().as_millis(),
                });
            }
            Err(e) => {
                eprintln!("--on-beat: {e}");
                return ExitCode::from(3);
            }
        }
    }
    if let Some(text) = args.text_visible.as_deref() {
        let t = Instant::now();
        let r = pixels
            .as_ref()
            .map(|p| text_visible(&snap, p, text, args.text_in.as_deref(), args.text_tolerance, 8))
            .unwrap_or(gamut::query::TextVisibleResult {
                ok: false,
                expected: text.to_string(),
                detected: None,
                edit_distance: None,
                tolerance: args.text_tolerance,
                selector: args.text_in.clone(),
                bbox: None,
                error: Some("no rendered pixels".into()),
            });
        if r.ok { passed += 1 } else { failed += 1 }
        entries.push(QueryEntry::TextVisible {
            ok: r.ok,
            expected: r.expected,
            detected: r.detected,
            edit_distance: r.edit_distance,
            tolerance: r.tolerance,
            selector: r.selector,
            error: r.error,
            exec_ms: t.elapsed().as_millis(),
        });
    }
    if args.snapshot {
        let t = Instant::now();
        entries.push(QueryEntry::Snapshot {
            node_count: snap.nodes.len(),
            exec_ms: t.elapsed().as_millis(),
        });
    }

    let out = QueryOutput {
        comp: args.comp.display().to_string(),
        t_secs: snap.t_secs,
        frame_index: snap.frame_index,
        queries: entries,
        summary: QuerySummary {
            passed,
            failed,
            total_ms: total_start.elapsed().as_millis(),
        },
    };

    if args.snapshot {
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

#[derive(Serialize)]
struct DiffSummary {
    ok: bool,
    metric: DiffMetric,
    threshold: f32,
    frames_compared: u32,
    frames_failed: u32,
    median_score: f32,
    p95_score: f32,
    worst: Option<FrameDiff>,
    total_ms: u128,
    report_path: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn run_diff(
    a: PathBuf,
    b: PathBuf,
    metric_s: String,
    threshold: f32,
    clip_s: Option<String>,
    max_diff_ratio: f32,
    report_path: Option<PathBuf>,
) -> ExitCode {
    let total_start = Instant::now();
    let metric = match metric_s.as_str() {
        "pixelmatch" => DiffMetric::Pixelmatch,
        "ssim" => DiffMetric::Ssim,
        other => {
            eprintln!("unknown --metric '{other}', want 'pixelmatch' or 'ssim'");
            return ExitCode::from(3);
        }
    };
    let clip = match clip_s.as_deref() {
        Some(s) => match parse_rect(s) {
            Some(r) => Some(r),
            None => {
                eprintln!("invalid --clip '{s}', want 'x,y,w,h'");
                return ExitCode::from(3);
            }
        },
        None => None,
    };
    let opts = DiffOptions {
        metric,
        threshold,
        clip,
        max_diff_ratio,
    };
    let result = match diff_videos(&a, &b, &opts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("diff failed: {e}");
            return ExitCode::from(3);
        }
    };

    // Optional full per-frame report sidecar.
    let mut report_str: Option<String> = None;
    if let Some(p) = report_path.as_ref() {
        let json = serde_json::to_string_pretty(&result).expect("diff report");
        if let Err(e) = std::fs::write(p, &json) {
            eprintln!("write --report {}: {e}", p.display());
            return ExitCode::from(3);
        }
        report_str = Some(p.display().to_string());
    }

    let summary = DiffSummary {
        ok: result.ok,
        metric: result.metric,
        threshold: result.threshold,
        frames_compared: result.frames_compared,
        frames_failed: result.frames_failed,
        median_score: result.median_score,
        p95_score: result.p95_score,
        worst: result.worst.clone(),
        total_ms: total_start.elapsed().as_millis(),
        report_path: report_str,
    };
    let json = serde_json::to_string_pretty(&summary).expect("summary");
    println!("{json}");

    if result.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn parse_xy(s: &str) -> Option<(i32, i32)> {
    let (a, b) = s.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn parse_rect(s: &str) -> Option<Rect> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 4 {
        return None;
    }
    Some(Rect {
        x: parts[0].trim().parse().ok()?,
        y: parts[1].trim().parse().ok()?,
        w: parts[2].trim().parse().ok()?,
        h: parts[3].trim().parse().ok()?,
    })
}

fn run_repl_mode(comp_path: PathBuf) -> ExitCode {
    let (comp, root_dir) = match Composition::from_json_path(&comp_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error loading {}: {e}", comp_path.display());
            return ExitCode::from(3);
        }
    };
    let processed = gamut::query::run_repl(&comp, &root_dir);
    eprintln!("gamut query --repl: processed {processed} command(s)");
    ExitCode::SUCCESS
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

/// Normalize an "image argument" into something Fal can consume.
///
/// - `http://` or `https://` URLs pass through unchanged.
/// - `data:` URLs pass through unchanged.
/// - Anything else is treated as a local file path: read the bytes,
///   detect the format via magic bytes, base64-encode, return a
///   `data:image/<format>;base64,<encoded>` URL.
///
/// This exists because subagents pass `--image <path>` and we don't
/// want them to bump into OS `ARG_MAX` (~1MB on macOS) by encoding to
/// base64 themselves. The adapters stay URL-agnostic; the CLI layer
/// does the path → data: URL conversion before any backend sees it.
fn image_arg_to_url(arg: &str) -> Result<String, String> {
    use gamut::backends::util::{base64_encode, ext_to_mime, sniff_image_ext};

    if arg.is_empty() {
        return Err("image argument is empty".into());
    }
    if arg.starts_with("http://") || arg.starts_with("https://") || arg.starts_with("data:") {
        return Ok(arg.to_string());
    }

    let path = std::path::Path::new(arg);
    let bytes = std::fs::read(path)
        .map_err(|e| format!("read image file {}: {e}", path.display()))?;
    if bytes.is_empty() {
        return Err(format!("image file {} is empty", path.display()));
    }
    let ext = sniff_image_ext(&bytes);
    let mime = ext_to_mime(ext);
    let encoded = base64_encode(&bytes);
    Ok(format!("data:{mime};base64,{encoded}"))
}

/// Argument bundle for the SceneStill variant orchestrator. Keeps the
/// handler block readable.
struct SceneStillVariantArgs {
    req: gamut::backends::image::RefConditionedImgRequest,
    resolved_backend: String,
    variants: u32,
    select_raw: String,
    criteria: Vec<String>,
    max_variants_cost: Option<f32>,
    mode: gamut::backends::RunMode,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
    dry_run: bool,
}

fn run_scene_still_variants(a: SceneStillVariantArgs) -> ExitCode {
    use gamut::backends::fal::{
        FalClient, FalNanoBananaProEditAdapter, FalPairwiseCompareAdapter,
        FalSeedreamEditAdapter, FalVisionVerifyAdapter,
    };
    use gamut::backends::image::{
        PairwiseCompareBackend, PairwiseCompareRequest, RefConditionedImgGenBackend,
        RefConditionedImgRequest, VisionVerifyBackend, VisionVerifyRequest,
    };
    use gamut::backends::{BackendError, RunMode};
    use gamut::variants::{
        check_aggregate_cost, default_criteria, enumerate_seeds, estimate_line,
        pairwise_estimate_line, run_pairwise_bracket, select_winner, BracketRound, CostGate,
        PairJudgments, SelectPolicy, VariantManifest, VariantRecord,
    };

    let SceneStillVariantArgs {
        req,
        resolved_backend,
        variants,
        select_raw,
        criteria,
        max_variants_cost,
        mode,
        cache,
        out,
        pretty,
        dry_run,
    } = a;

    let policy = match SelectPolicy::parse(&select_raw) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(3);
        }
    };

    let client_factory = || -> Result<FalClient, BackendError> {
        if dry_run {
            Ok(FalClient::with_key("dry-run", &cache))
        } else {
            FalClient::from_env(&cache)
        }
    };

    // Build adapter + capture per-call cost up front; needed for the
    // aggregate cost gate.
    enum AdapterEnum {
        Seedream(FalSeedreamEditAdapter),
        Nbp(FalNanoBananaProEditAdapter),
    }
    let (adapter, provider, per_call_cost) = match resolved_backend.as_str() {
        "fal-seedream-v45-edit" => {
            let client = match client_factory() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("backend fal-seedream-v45-edit: {e}");
                    if let BackendError::MissingCredential(name) = &e {
                        eprintln!("set {name} or pass --dry-run to preview.");
                    }
                    return ExitCode::from(2);
                }
            };
            let a = FalSeedreamEditAdapter::new(client);
            let cost = a.estimate_cost(&req).cost_usd;
            (
                AdapterEnum::Seedream(a),
                "fal-seedream-v45-edit".to_string(),
                cost,
            )
        }
        "fal-nano-banana-pro-edit" => {
            let client = match client_factory() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("backend fal-nano-banana-pro-edit: {e}");
                    if let BackendError::MissingCredential(name) = &e {
                        eprintln!("set {name} or pass --dry-run to preview.");
                    }
                    return ExitCode::from(2);
                }
            };
            let a = FalNanoBananaProEditAdapter::new(client);
            let cost = a.estimate_cost(&req).cost_usd;
            (
                AdapterEnum::Nbp(a),
                "fal-nano-banana-pro-edit".to_string(),
                cost,
            )
        }
        other => {
            eprintln!("unknown --backend '{other}'");
            return ExitCode::from(3);
        }
    };

    // Pairwise judging adds (N-1) × $0.01 calls on top of gen cost.
    let per_judge_usd = if matches!(policy, SelectPolicy::PairwiseTournament) {
        gamut::backends::fal::pairwise_compare::PRICE_PER_CALL_USD
    } else {
        0.0
    };
    if matches!(policy, SelectPolicy::PairwiseTournament) {
        eprintln!(
            "{}",
            pairwise_estimate_line(variants, per_call_cost, per_judge_usd)
        );
    } else {
        eprintln!("{}", estimate_line(variants, per_call_cost));
    }
    let aggregate_per_variant =
        per_call_cost + per_judge_usd * (variants.saturating_sub(1) as f32) / (variants.max(1) as f32);
    match check_aggregate_cost(aggregate_per_variant, variants, max_variants_cost) {
        CostGate::Block {
            estimated_usd,
            ceiling_usd,
        } => {
            eprintln!(
                "aggregate cost ${estimated_usd:.4} exceeds --max-variants-cost ${ceiling_usd:.4}"
            );
            return ExitCode::from(2);
        }
        CostGate::Pass { .. } => {}
    }

    let seeds = enumerate_seeds(req.seed, variants);
    let adapter_ref = &adapter;
    let req_ref = &req;

    let outcomes: Vec<(u64, Result<_, BackendError>, u64)> = std::thread::scope(|s| {
        let handles: Vec<_> = seeds
            .iter()
            .copied()
            .map(|seed_value| {
                s.spawn(move || {
                    let mut per_req: RefConditionedImgRequest = req_ref.clone();
                    per_req.seed = Some(seed_value);
                    let start = std::time::Instant::now();
                    let r = match adapter_ref {
                        AdapterEnum::Seedream(a) => a.generate(&per_req, mode),
                        AdapterEnum::Nbp(a) => a.generate(&per_req, mode),
                    };
                    let elapsed_ms = start.elapsed().as_millis() as u64;
                    (seed_value, r, elapsed_ms)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let need_vlm = matches!(policy, SelectPolicy::MaxVlm) && !dry_run;
    let criteria_resolved = if criteria.is_empty() {
        default_criteria(None)
    } else {
        criteria
    };
    let verifier = if need_vlm {
        match client_factory() {
            Ok(c) => Some(FalVisionVerifyAdapter::new(c)),
            Err(e) => {
                eprintln!("max-vlm requested but VLM client init failed: {e}");
                None
            }
        }
    } else {
        None
    };

    let mut records: Vec<VariantRecord<gamut::backends::image::ImageResult>> = Vec::new();
    let mut succeeded = 0u32;
    let mut total_cost = 0.0f32;
    for (idx, (seed_value, result, elapsed_ms)) in outcomes.into_iter().enumerate() {
        match result {
            Ok(outcome) => {
                succeeded += 1;
                total_cost += outcome.cost_estimate_usd;
                let mut rec = VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: Some(outcome.response.clone()),
                    provider: Some(outcome.provider.clone()),
                    request_hash: Some(outcome.request_hash.clone()),
                    cached: outcome.cached,
                    cost_estimate_usd: outcome.cost_estimate_usd,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: None,
                };
                if let Some(v) = verifier.as_ref() {
                    let img_url = match image_arg_to_url(
                        &outcome.response.image_path.to_string_lossy(),
                    ) {
                        Ok(u) => u,
                        Err(e) => {
                            eprintln!("variant {idx}: vlm-input: {e}");
                            records.push(rec);
                            continue;
                        }
                    };
                    let vreq = VisionVerifyRequest::new(img_url, criteria_resolved.clone());
                    match v.verify(&vreq, RunMode::Live { max_cost_usd: 0.05 }) {
                        Ok(vo) => {
                            let pass = vo
                                .response
                                .findings
                                .iter()
                                .filter(|f| {
                                    matches!(
                                        f.status,
                                        gamut::backends::image::FindingStatus::Pass
                                    )
                                })
                                .count() as u32;
                            rec.vlm_pass_count = Some(pass);
                            rec.vlm_total = Some(vo.response.findings.len() as u32);
                            total_cost += vo.cost_estimate_usd;
                        }
                        Err(e) => {
                            eprintln!("variant {idx}: vlm verify: {e}");
                        }
                    }
                }
                records.push(rec);
            }
            Err(e) => {
                records.push(VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: None,
                    provider: Some(provider.clone()),
                    request_hash: None,
                    cached: false,
                    cost_estimate_usd: 0.0,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: Some(e.to_string()),
                });
            }
        }
    }

    // Pairwise tournament: run the bracket, override winner, accumulate cost.
    let mut bracket_history: Vec<BracketRound> = Vec::new();
    let mut pairwise_winner: Option<u32> = None;
    if matches!(policy, SelectPolicy::PairwiseTournament) {
        let pair_adapter = if dry_run {
            Some(FalPairwiseCompareAdapter::new(FalClient::with_key(
                "dry-run", &cache,
            )))
        } else {
            client_factory().ok().map(FalPairwiseCompareAdapter::new)
        };
        if let Some(pair_adapter) = pair_adapter {
            // Build the competitor list from successful records that
            // have a usable image_url. The bracket runner expects them
            // in seed order — which records already is.
            let competitors: Vec<(u32, u64, String)> = records
                .iter()
                .filter_map(|r| {
                    let resp = r.response.as_ref()?;
                    let url = image_arg_to_url(&resp.image_path.to_string_lossy()).ok()?;
                    Some((r.index, r.seed, url))
                })
                .collect();
            let comp_pairs: Vec<(u32, u64)> =
                competitors.iter().map(|(i, s, _)| (*i, *s)).collect();
            let lookup: std::collections::HashMap<u32, String> = competitors
                .iter()
                .map(|(i, _, u)| (*i, u.clone()))
                .collect();
            let brief_excerpt = if criteria_resolved.is_empty() {
                "see shot prompt".to_string()
            } else {
                criteria_resolved.join("; ")
            };
            let shot_prompt = req.prompt.clone();
            let pair_mode = if dry_run {
                RunMode::DryRun
            } else {
                RunMode::Live { max_cost_usd: 0.05 }
            };
            let mut pair_cost_accum = 0.0f32;
            let bracket = run_pairwise_bracket(
                &comp_pairs,
                |ai, _aseed, bi, _bseed| -> Result<PairJudgments, String> {
                    let aurl = lookup.get(&ai).ok_or_else(|| {
                        format!("variant {ai} missing image_url for pairwise compare")
                    })?;
                    let burl = lookup.get(&bi).ok_or_else(|| {
                        format!("variant {bi} missing image_url for pairwise compare")
                    })?;
                    let preq = PairwiseCompareRequest::new(
                        aurl.clone(),
                        burl.clone(),
                        brief_excerpt.clone(),
                        shot_prompt.clone(),
                    );
                    let out = pair_adapter
                        .compare(&preq, pair_mode)
                        .map_err(|e| format!("pairwise compare {ai} vs {bi}: {e}"))?;
                    pair_cost_accum += out.cost_estimate_usd;
                    Ok(PairJudgments {
                        subject_fidelity: verdict_from_str(&out.response.subject_fidelity),
                        composition: verdict_from_str(&out.response.composition),
                        lighting_color: verdict_from_str(&out.response.lighting_color),
                        production: verdict_from_str(&out.response.production),
                        rationale: out.response.rationale,
                    })
                },
            );
            match bracket {
                Ok((champ, history)) => {
                    pairwise_winner = champ;
                    bracket_history = history;
                    total_cost += pair_cost_accum;
                }
                Err(e) => {
                    eprintln!("pairwise tournament failed: {e} (falling back to first-success)");
                }
            }
        } else {
            eprintln!("pairwise-tournament requested but pairwise client init failed");
        }
    }

    let winner = if matches!(policy, SelectPolicy::PairwiseTournament) {
        pairwise_winner.or_else(|| {
            records
                .iter()
                .find(|r| r.is_success())
                .map(|r| r.index)
        })
    } else {
        select_winner(policy, &records)
    };
    let winner_reason = if matches!(policy, SelectPolicy::PairwiseTournament) {
        format_pairwise_winner_reason(winner, &bracket_history, &records)
    } else {
        format_winner_reason(policy, winner, &records)
    };

    if let (Some(idx), Some(dest)) = (winner, out.as_ref()) {
        if let Some(r) = records.get(idx as usize) {
            if let Some(resp) = &r.response {
                if resp.image_bytes > 0 {
                    if let Err(e) = std::fs::copy(&resp.image_path, dest) {
                        eprintln!(
                            "copy {} → {}: {e}",
                            resp.image_path.display(),
                            dest.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
        }
    }

    let manifest = VariantManifest {
        select: policy,
        requested: variants,
        succeeded,
        total_cost_usd: total_cost,
        variants: records,
        winner,
        winner_reason,
        bracket: bracket_history,
    };
    let formatted = if pretty {
        serde_json::to_string_pretty(&manifest)
    } else {
        serde_json::to_string(&manifest)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );
    if succeeded == 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

/// Argument bundle for the ShotOp::Still variant orchestrator.
struct ShotStillVariantArgs {
    req: gamut::backends::image::Txt2ImgRequest,
    backend: String,
    variants: u32,
    select_raw: String,
    criteria: Vec<String>,
    max_variants_cost: Option<f32>,
    mode: gamut::backends::RunMode,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
    dry_run: bool,
}

fn run_shot_still_variants(a: ShotStillVariantArgs) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalFluxSchnellAdapter, FalVisionVerifyAdapter};
    use gamut::backends::image::{
        Txt2ImgBackend, Txt2ImgRequest, VisionVerifyBackend, VisionVerifyRequest,
    };
    use gamut::backends::{BackendError, RunMode};
    use gamut::variants::{
        check_aggregate_cost, default_criteria, enumerate_seeds, estimate_line, select_winner,
        CostGate, SelectPolicy, VariantManifest, VariantRecord,
    };

    let ShotStillVariantArgs {
        req,
        backend,
        variants,
        select_raw,
        criteria,
        max_variants_cost,
        mode,
        cache,
        out,
        pretty,
        dry_run,
    } = a;

    let policy = match SelectPolicy::parse(&select_raw) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(3);
        }
    };
    if backend != "fal-flux-schnell" {
        eprintln!("unknown --backend '{backend}', want fal-flux-schnell");
        return ExitCode::from(3);
    }
    let client_factory = || -> Result<FalClient, BackendError> {
        if dry_run {
            Ok(FalClient::with_key("dry-run", &cache))
        } else {
            FalClient::from_env(&cache)
        }
    };
    let adapter = match client_factory() {
        Ok(c) => FalFluxSchnellAdapter::new(c),
        Err(e) => {
            eprintln!("backend fal-flux-schnell: {e}");
            if let BackendError::MissingCredential(name) = &e {
                eprintln!("set {name} or pass --dry-run to preview.");
            }
            return ExitCode::from(2);
        }
    };
    let per_call_cost = adapter.estimate_cost(&req).cost_usd;
    eprintln!("{}", estimate_line(variants, per_call_cost));
    if let CostGate::Block {
        estimated_usd,
        ceiling_usd,
    } = check_aggregate_cost(per_call_cost, variants, max_variants_cost)
    {
        eprintln!(
            "aggregate cost ${estimated_usd:.4} exceeds --max-variants-cost ${ceiling_usd:.4}"
        );
        return ExitCode::from(2);
    }
    let seeds = enumerate_seeds(req.seed, variants);
    let adapter_ref = &adapter;
    let req_ref = &req;
    let outcomes: Vec<(u64, Result<_, BackendError>, u64)> = std::thread::scope(|s| {
        let handles: Vec<_> = seeds
            .iter()
            .copied()
            .map(|seed_value| {
                s.spawn(move || {
                    let mut per_req: Txt2ImgRequest = req_ref.clone();
                    per_req.seed = Some(seed_value);
                    let start = std::time::Instant::now();
                    let r = adapter_ref.generate(&per_req, mode);
                    (seed_value, r, start.elapsed().as_millis() as u64)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let need_vlm = matches!(policy, SelectPolicy::MaxVlm) && !dry_run;
    let criteria_resolved = if criteria.is_empty() {
        default_criteria(None)
    } else {
        criteria
    };
    let verifier = if need_vlm {
        client_factory().ok().map(FalVisionVerifyAdapter::new)
    } else {
        None
    };

    let mut records: Vec<VariantRecord<gamut::backends::image::ImageResult>> = Vec::new();
    let mut succeeded = 0u32;
    let mut total_cost = 0.0f32;
    for (idx, (seed_value, result, elapsed_ms)) in outcomes.into_iter().enumerate() {
        match result {
            Ok(outcome) => {
                succeeded += 1;
                total_cost += outcome.cost_estimate_usd;
                let mut rec = VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: Some(outcome.response.clone()),
                    provider: Some(outcome.provider.clone()),
                    request_hash: Some(outcome.request_hash.clone()),
                    cached: outcome.cached,
                    cost_estimate_usd: outcome.cost_estimate_usd,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: None,
                };
                if let Some(v) = verifier.as_ref() {
                    if let Ok(url) =
                        image_arg_to_url(&outcome.response.image_path.to_string_lossy())
                    {
                        let vreq = VisionVerifyRequest::new(url, criteria_resolved.clone());
                        if let Ok(vo) = v.verify(&vreq, RunMode::Live { max_cost_usd: 0.05 }) {
                            let pass = vo
                                .response
                                .findings
                                .iter()
                                .filter(|f| {
                                    matches!(
                                        f.status,
                                        gamut::backends::image::FindingStatus::Pass
                                    )
                                })
                                .count() as u32;
                            rec.vlm_pass_count = Some(pass);
                            rec.vlm_total = Some(vo.response.findings.len() as u32);
                            total_cost += vo.cost_estimate_usd;
                        }
                    }
                }
                records.push(rec);
            }
            Err(e) => {
                records.push(VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: None,
                    provider: Some("fal-flux-schnell".into()),
                    request_hash: None,
                    cached: false,
                    cost_estimate_usd: 0.0,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: Some(e.to_string()),
                });
            }
        }
    }
    let bracket_history: Vec<gamut::variants::BracketRound> = Vec::new();
    if matches!(policy, SelectPolicy::PairwiseTournament) {
        eprintln!(
            "pairwise-tournament not wired for shot-still; falling back to first-success"
        );
    }
    let winner_policy = if matches!(policy, SelectPolicy::PairwiseTournament) {
        SelectPolicy::First
    } else {
        policy
    };
    let winner = select_winner(winner_policy, &records);
    let winner_reason = format_winner_reason(winner_policy, winner, &records);
    if let (Some(idx), Some(dest)) = (winner, out.as_ref()) {
        if let Some(r) = records.get(idx as usize) {
            if let Some(resp) = &r.response {
                if resp.image_bytes > 0 {
                    if let Err(e) = std::fs::copy(&resp.image_path, dest) {
                        eprintln!(
                            "copy {} → {}: {e}",
                            resp.image_path.display(),
                            dest.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
        }
    }
    let manifest = VariantManifest {
        select: policy,
        requested: variants,
        succeeded,
        total_cost_usd: total_cost,
        variants: records,
        winner,
        winner_reason,
        bracket: bracket_history,
    };
    let formatted = if pretty {
        serde_json::to_string_pretty(&manifest)
    } else {
        serde_json::to_string(&manifest)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );
    if succeeded == 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

/// Map a `"A"` / `"B"` / `"tie"` string into `PairVerdict`. Unknown
/// strings fall back to `Tie` so the bracket runner stays moving — the
/// upstream pairwise adapter already rejects truly unknown verdicts.
fn verdict_from_str(s: &str) -> gamut::variants::PairVerdict {
    match s.trim().to_ascii_uppercase().as_str() {
        "A" => gamut::variants::PairVerdict::A,
        "B" => gamut::variants::PairVerdict::B,
        _ => gamut::variants::PairVerdict::Tie,
    }
}

fn format_pairwise_winner_reason<R>(
    winner: Option<u32>,
    bracket: &[gamut::variants::BracketRound],
    records: &[gamut::variants::VariantRecord<R>],
) -> String {
    if records.iter().all(|r| !r.is_success()) {
        return "no variant succeeded".into();
    }
    let Some(idx) = winner else {
        return "pairwise tournament produced no champion".into();
    };
    let rounds = bracket.len();
    let ties = bracket.iter().filter(|r| r.seed_tiebreak).count();
    if ties == 0 {
        format!("pairwise-tournament ({rounds} pairs) → variant {idx}")
    } else {
        format!(
            "pairwise-tournament ({rounds} pairs, {ties} seed-tiebreak) → variant {idx}"
        )
    }
}

fn format_winner_reason<R>(
    policy: gamut::variants::SelectPolicy,
    winner: Option<u32>,
    records: &[gamut::variants::VariantRecord<R>],
) -> String {
    use gamut::variants::SelectPolicy;
    if records.iter().all(|r| !r.is_success()) {
        return "no variant succeeded".into();
    }
    match (policy, winner) {
        (SelectPolicy::User, _) => "user selection — caller picks from manifest".into(),
        (SelectPolicy::First, Some(i)) => format!("first-success → variant {i}"),
        (SelectPolicy::Cheapest, Some(i)) => format!("cheapest-elapsed → variant {i}"),
        (SelectPolicy::MaxVlm, Some(i)) => {
            let r = &records[i as usize];
            let p = r.vlm_pass_count.unwrap_or(0);
            let t = r.vlm_total.unwrap_or(0);
            if t == 0 {
                format!("max-vlm (no scores; fallback first-success) → variant {i}")
            } else {
                format!("max-vlm pass={p}/{t} → variant {i}")
            }
        }
        _ => String::new(),
    }
}

/// Argument bundle for the ShotOp::Txt2Vid variant orchestrator.
struct Txt2VidVariantArgs {
    req: gamut::backends::video::Txt2VidRequest,
    backend: String,
    variants: u32,
    select_raw: String,
    max_variants_cost: Option<f32>,
    mode: gamut::backends::RunMode,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
    dry_run: bool,
}

fn run_txt2vid_variants(a: Txt2VidVariantArgs) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalWanT2vAdapter};
    use gamut::backends::video::{Txt2VidGenBackend, Txt2VidRequest};
    use gamut::backends::BackendError;
    use gamut::variants::{
        check_aggregate_cost, enumerate_seeds, estimate_line, select_winner, CostGate,
        SelectPolicy, VariantManifest, VariantRecord,
    };

    let Txt2VidVariantArgs {
        req,
        backend,
        variants,
        select_raw,
        max_variants_cost,
        mode,
        cache,
        out,
        pretty,
        dry_run,
    } = a;
    let mut policy = match SelectPolicy::parse(&select_raw) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(3);
        }
    };
    if matches!(policy, SelectPolicy::MaxVlm) {
        eprintln!("--select max-vlm not supported for clip variants yet — falling back to `first`");
        policy = SelectPolicy::First;
    }
    if backend != "fal-wan-t2v" {
        eprintln!("unknown --backend '{backend}', want fal-wan-t2v");
        return ExitCode::from(3);
    }
    let client = if dry_run {
        FalClient::with_key("dry-run", &cache)
    } else {
        match FalClient::from_env(&cache) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("backend fal-wan-t2v: {e}");
                if let BackendError::MissingCredential(name) = &e {
                    eprintln!("set {name} or pass --dry-run to preview.");
                }
                return ExitCode::from(2);
            }
        }
    };
    let adapter = FalWanT2vAdapter::new(client);
    let per_call_cost = adapter.estimate_cost(&req).cost_usd;
    eprintln!("{}", estimate_line(variants, per_call_cost));
    if let CostGate::Block {
        estimated_usd,
        ceiling_usd,
    } = check_aggregate_cost(per_call_cost, variants, max_variants_cost)
    {
        eprintln!(
            "aggregate cost ${estimated_usd:.4} exceeds --max-variants-cost ${ceiling_usd:.4}"
        );
        return ExitCode::from(2);
    }
    let seeds = enumerate_seeds(req.seed, variants);
    let adapter_ref = &adapter;
    let req_ref = &req;
    let outcomes: Vec<(u64, Result<_, BackendError>, u64)> = std::thread::scope(|s| {
        let handles: Vec<_> = seeds
            .iter()
            .copied()
            .map(|seed_value| {
                s.spawn(move || {
                    let mut per_req: Txt2VidRequest = req_ref.clone();
                    per_req.seed = Some(seed_value);
                    let start = std::time::Instant::now();
                    let r = adapter_ref.generate(&per_req, mode);
                    (seed_value, r, start.elapsed().as_millis() as u64)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut records: Vec<VariantRecord<gamut::backends::video::VideoResult>> = Vec::new();
    let mut succeeded = 0u32;
    let mut total_cost = 0.0f32;
    for (idx, (seed_value, result, elapsed_ms)) in outcomes.into_iter().enumerate() {
        match result {
            Ok(outcome) => {
                succeeded += 1;
                total_cost += outcome.cost_estimate_usd;
                records.push(VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: Some(outcome.response),
                    provider: Some(outcome.provider),
                    request_hash: Some(outcome.request_hash),
                    cached: outcome.cached,
                    cost_estimate_usd: outcome.cost_estimate_usd,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: None,
                });
            }
            Err(e) => {
                records.push(VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: None,
                    provider: Some("fal-wan-t2v".into()),
                    request_hash: None,
                    cached: false,
                    cost_estimate_usd: 0.0,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: Some(e.to_string()),
                });
            }
        }
    }
    let bracket_history: Vec<gamut::variants::BracketRound> = Vec::new();
    if matches!(policy, SelectPolicy::PairwiseTournament) {
        eprintln!(
            "pairwise-tournament not wired for video variants; falling back to first-success"
        );
    }
    let video_policy = if matches!(policy, SelectPolicy::PairwiseTournament) {
        SelectPolicy::First
    } else {
        policy
    };
    let winner = select_winner(video_policy, &records);
    let winner_reason = format_winner_reason(video_policy, winner, &records);
    if let (Some(idx), Some(dest)) = (winner, out.as_ref()) {
        if let Some(r) = records.get(idx as usize) {
            if let Some(resp) = &r.response {
                if resp.video_bytes > 0 {
                    if let Err(e) = std::fs::copy(&resp.video_path, dest) {
                        eprintln!(
                            "copy {} → {}: {e}",
                            resp.video_path.display(),
                            dest.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
        }
    }
    let manifest = VariantManifest {
        select: policy,
        requested: variants,
        succeeded,
        total_cost_usd: total_cost,
        variants: records,
        winner,
        winner_reason,
        bracket: bracket_history,
    };
    let formatted = if pretty {
        serde_json::to_string_pretty(&manifest)
    } else {
        serde_json::to_string(&manifest)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );
    if succeeded == 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

/// Argument bundle for the ShotOp::Img2Vid variant orchestrator.
struct Img2VidVariantArgs {
    req: gamut::backends::video::Img2VidRequest,
    backend: String,
    variants: u32,
    select_raw: String,
    max_variants_cost: Option<f32>,
    mode: gamut::backends::RunMode,
    cache: PathBuf,
    out: Option<PathBuf>,
    pretty: bool,
    dry_run: bool,
}

fn run_img2vid_variants(a: Img2VidVariantArgs) -> ExitCode {
    use gamut::backends::fal::{FalClient, FalKlingO1Adapter, FalWanI2vAdapter};
    use gamut::backends::video::{Img2VidGenBackend, Img2VidRequest};
    use gamut::backends::BackendError;
    use gamut::variants::{
        check_aggregate_cost, enumerate_seeds, estimate_line, select_winner, CostGate,
        SelectPolicy, VariantManifest, VariantRecord,
    };

    let Img2VidVariantArgs {
        req,
        backend,
        variants,
        select_raw,
        max_variants_cost,
        mode,
        cache,
        out,
        pretty,
        dry_run,
    } = a;
    let mut policy = match SelectPolicy::parse(&select_raw) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(3);
        }
    };
    if matches!(policy, SelectPolicy::MaxVlm) {
        eprintln!("--select max-vlm not supported for clip variants yet — falling back to `first`");
        policy = SelectPolicy::First;
    }
    enum AdapterEnum {
        Wan(FalWanI2vAdapter),
        Kling(FalKlingO1Adapter),
    }
    let client_factory = || -> Result<FalClient, BackendError> {
        if dry_run {
            Ok(FalClient::with_key("dry-run", &cache))
        } else {
            FalClient::from_env(&cache)
        }
    };
    let (adapter, per_call_cost, provider) = match backend.as_str() {
        "fal-wan-i2v" => {
            let c = match client_factory() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("backend fal-wan-i2v: {e}");
                    return ExitCode::from(2);
                }
            };
            let a = FalWanI2vAdapter::new(c);
            let cost = a.estimate_cost(&req).cost_usd;
            (AdapterEnum::Wan(a), cost, "fal-wan-i2v".to_string())
        }
        "fal-kling-o1" => {
            let c = match client_factory() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("backend fal-kling-o1: {e}");
                    return ExitCode::from(2);
                }
            };
            let a = FalKlingO1Adapter::new(c);
            let cost = a.estimate_cost(&req).cost_usd;
            (AdapterEnum::Kling(a), cost, "fal-kling-o1".to_string())
        }
        other => {
            eprintln!("unknown --backend '{other}', want fal-wan-i2v or fal-kling-o1");
            return ExitCode::from(3);
        }
    };
    eprintln!("{}", estimate_line(variants, per_call_cost));
    if let CostGate::Block {
        estimated_usd,
        ceiling_usd,
    } = check_aggregate_cost(per_call_cost, variants, max_variants_cost)
    {
        eprintln!(
            "aggregate cost ${estimated_usd:.4} exceeds --max-variants-cost ${ceiling_usd:.4}"
        );
        return ExitCode::from(2);
    }
    let seeds = enumerate_seeds(req.seed, variants);
    let adapter_ref = &adapter;
    let req_ref = &req;
    let outcomes: Vec<(u64, Result<_, BackendError>, u64)> = std::thread::scope(|s| {
        let handles: Vec<_> = seeds
            .iter()
            .copied()
            .map(|seed_value| {
                s.spawn(move || {
                    let mut per_req: Img2VidRequest = req_ref.clone();
                    per_req.seed = Some(seed_value);
                    let start = std::time::Instant::now();
                    let r = match adapter_ref {
                        AdapterEnum::Wan(a) => a.generate(&per_req, mode),
                        AdapterEnum::Kling(a) => a.generate(&per_req, mode),
                    };
                    (seed_value, r, start.elapsed().as_millis() as u64)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut records: Vec<VariantRecord<gamut::backends::video::VideoResult>> = Vec::new();
    let mut succeeded = 0u32;
    let mut total_cost = 0.0f32;
    for (idx, (seed_value, result, elapsed_ms)) in outcomes.into_iter().enumerate() {
        match result {
            Ok(outcome) => {
                succeeded += 1;
                total_cost += outcome.cost_estimate_usd;
                records.push(VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: Some(outcome.response),
                    provider: Some(outcome.provider),
                    request_hash: Some(outcome.request_hash),
                    cached: outcome.cached,
                    cost_estimate_usd: outcome.cost_estimate_usd,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: None,
                });
            }
            Err(e) => {
                records.push(VariantRecord {
                    index: idx as u32,
                    seed: seed_value,
                    response: None,
                    provider: Some(provider.clone()),
                    request_hash: None,
                    cached: false,
                    cost_estimate_usd: 0.0,
                    elapsed_ms,
                    vlm_pass_count: None,
                    vlm_total: None,
                    error: Some(e.to_string()),
                });
            }
        }
    }
    let bracket_history: Vec<gamut::variants::BracketRound> = Vec::new();
    if matches!(policy, SelectPolicy::PairwiseTournament) {
        eprintln!(
            "pairwise-tournament not wired for video variants; falling back to first-success"
        );
    }
    let video_policy = if matches!(policy, SelectPolicy::PairwiseTournament) {
        SelectPolicy::First
    } else {
        policy
    };
    let winner = select_winner(video_policy, &records);
    let winner_reason = format_winner_reason(video_policy, winner, &records);
    if let (Some(idx), Some(dest)) = (winner, out.as_ref()) {
        if let Some(r) = records.get(idx as usize) {
            if let Some(resp) = &r.response {
                if resp.video_bytes > 0 {
                    if let Err(e) = std::fs::copy(&resp.video_path, dest) {
                        eprintln!(
                            "copy {} → {}: {e}",
                            resp.video_path.display(),
                            dest.display()
                        );
                        return ExitCode::from(2);
                    }
                }
            }
        }
    }
    let manifest = VariantManifest {
        select: policy,
        requested: variants,
        succeeded,
        total_cost_usd: total_cost,
        variants: records,
        winner,
        winner_reason,
        bracket: bracket_history,
    };
    let formatted = if pretty {
        serde_json::to_string_pretty(&manifest)
    } else {
        serde_json::to_string(&manifest)
    };
    println!(
        "{}",
        formatted.unwrap_or_else(|e| format!(r#"{{"error":"{e}"}}"#))
    );
    if succeeded == 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod image_arg_tests {
    use super::image_arg_to_url;
    use std::io::Write;

    #[test]
    fn https_url_passes_through() {
        let url = "https://example.com/cat.jpg";
        assert_eq!(image_arg_to_url(url).unwrap(), url);
    }

    #[test]
    fn http_url_passes_through() {
        let url = "http://example.com/cat.jpg";
        assert_eq!(image_arg_to_url(url).unwrap(), url);
    }

    #[test]
    fn data_url_passes_through() {
        let url = "data:image/png;base64,iVBORw0KGgo=";
        assert_eq!(image_arg_to_url(url).unwrap(), url);
    }

    #[test]
    fn local_png_becomes_data_url() {
        let dir = std::env::temp_dir().join("gamut-image-arg-png");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tiny.png");
        let png_magic: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01";
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(png_magic).unwrap();
        drop(f);
        let url = image_arg_to_url(path.to_str().unwrap()).unwrap();
        assert!(
            url.starts_with("data:image/png;base64,"),
            "expected png data URL, got {}",
            &url[..url.len().min(64)]
        );
    }

    #[test]
    fn local_jpeg_becomes_data_url() {
        let dir = std::env::temp_dir().join("gamut-image-arg-jpg");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tiny.jpg");
        let jpeg_magic: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00";
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(jpeg_magic).unwrap();
        drop(f);
        let url = image_arg_to_url(path.to_str().unwrap()).unwrap();
        assert!(
            url.starts_with("data:image/jpeg;base64,"),
            "expected jpeg data URL, got {}",
            &url[..url.len().min(64)]
        );
    }

    #[test]
    fn missing_file_errors_clearly() {
        let err = image_arg_to_url("/nonexistent/path/to/image-xyz123.png").unwrap_err();
        assert!(
            err.contains("read image file"),
            "error should mention the file: {err}"
        );
    }

    #[test]
    fn empty_arg_errors_clearly() {
        let err = image_arg_to_url("").unwrap_err();
        assert!(err.contains("empty"), "error should mention empty: {err}");
    }
}

#[cfg(test)]
mod insert_into_scene_tests {
    use super::*;

    #[test]
    fn instruction_matches_spike_recipe() {
        let expected = "merge these two reference images: take the product from the LEFT half and place it naturally into the scene from the RIGHT half, matching the right-half's lighting direction, color temperature, and shadow geometry; output only the merged scene without the side-by-side layout, leave the right-half scene composition unchanged";
        assert_eq!(INSERT_INTO_SCENE_INSTRUCTION, expected);
    }

    #[test]
    fn instruction_keeps_load_bearing_phrases() {
        let i = INSERT_INTO_SCENE_INSTRUCTION;
        assert!(i.contains("LEFT half"));
        assert!(i.contains("RIGHT half"));
        assert!(i.contains("output only the merged scene without the side-by-side layout"));
        assert!(i.contains("leave the right-half scene composition unchanged"));
    }

    #[test]
    fn retry_cap_matches_spec() {
        assert_eq!(INSERT_INTO_SCENE_MAX_RETRIES, 3);
    }

    #[test]
    fn resolve_local_path_rejects_https() {
        let err = resolve_local_path("https://example.com/x.png").unwrap_err();
        assert!(err.contains("URL inputs not supported"));
    }

    #[test]
    fn resolve_local_path_rejects_missing_file() {
        let err = resolve_local_path("/nonexistent/insert-into-scene-x.png").unwrap_err();
        assert!(err.contains("does not exist"));
    }

    #[test]
    fn resolve_local_path_accepts_real_file() {
        let dir = std::env::temp_dir().join("gamut-insert-into-scene-resolve");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.png");
        std::fs::write(&p, b"x").unwrap();
        let out = resolve_local_path(p.to_str().unwrap()).unwrap();
        assert_eq!(out, p);
    }
}
