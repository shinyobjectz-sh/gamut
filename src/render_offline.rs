//! Offline orchestrator — walk a composition spec, produce an MP4.
//!
//! Given a [`Composition`] describing a series of scenes (HTML files with
//! CSS animations) and audio cues, this module:
//!
//! 1. Opens a [`VideoEncoder`] at the composition's resolution + framerate.
//! 2. For each frame, identifies the active scene, advances Stylo's CSS
//!    animation clock via `BaseDocument::resolve(now)`, renders the document
//!    via Blitz/Vello-CPU, and pushes the RGBA buffer into the encoder.
//! 3. Builds an [`AudioMixer`] from the composition's cues, renders the full
//!    audio buffer.
//! 4. Writes a stereo PCM WAV alongside the MP4. (Container-side audio mux
//!    into the same MP4 is a follow-on — the rsmpeg encoder is video-only
//!    today.)
//!
//! Scope intentionally narrow: in-memory composition struct, no JSON IR
//! parsing here — that lives in the CLI (Phase 6). Per the v3 plan: clean
//! and DRY, single crate.
//!
//! ## Typical use
//!
//! ```ignore
//! use gamut::render_offline::{render_composition, Composition, SceneSpec};
//! use std::path::PathBuf;
//!
//! let comp = Composition {
//!     width: 1280, height: 720, fps: 30, duration_frames: 60,
//!     scenes: vec![SceneSpec {
//!         html_path: PathBuf::from("scenes/title.html"),
//!         start_frame: 0, duration_frames: 60,
//!     }],
//!     audio_cues: vec![],
//! };
//! let stats = render_composition(&comp, &PathBuf::from("."), &PathBuf::from("out.mp4"))?;
//! ```

use crate::audio::{AudioCue, AudioMixer};
use crate::inline_video::{discover_and_seed, update_inline_video_frames, InlineVideo};
use crate::query::diff::decode_rgba_frames;
use crate::render::{load_html_with_base, Renderer};
use crate::video::{Codec, RgbaFrame, VideoEncoder, VideoError};
use blitz_html::HtmlDocument;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One scene placed on the timeline. Resolves relative `html_path` against the
/// composition root directory passed to [`render_composition`].
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SceneSpec {
    /// Path to the scene's HTML file, relative to the composition root.
    pub html_path: PathBuf,
    /// First frame the scene is visible on (inclusive).
    pub start_frame: u32,
    /// Number of frames the scene is visible.
    pub duration_frames: u32,
    /// Optional shader transition into this scene. When present, the first
    /// `transition_in.duration_secs` of the scene's timeline are rendered
    /// as a shady-driven crossfade/wipe/etc. from the previous scene's last
    /// settled frame to this scene's content.
    #[serde(default)]
    pub transition_in: Option<TransitionSpec>,

    /// Optional MP4 path used as the visible background under the HTML
    /// overlay. When set, the HTML is rendered with a transparent
    /// background and alpha-composited over the video clip at the scene's
    /// local time. The clip loops if the scene is longer than the clip.
    #[serde(default)]
    pub video_bg: Option<PathBuf>,
}

/// Declares a shader transition into a scene. Currently only inline shady
/// source is supported; file-source (`src: "transitions/wipe.shady"`) is a
/// small follow-on once we hit a use case for reusable transitions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TransitionSpec {
    /// Inline shady source expression. Must produce a 2-input transition
    /// — `src(0)` = previous scene, `src(1)` = this scene. The `progress`
    /// CSS prop (0..1) is bound by the orchestrator.
    pub shady: String,
    /// Transition window length in seconds.
    pub duration_secs: f32,
}

/// One audio cue scheduled against the composition timeline.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AudioCueSpec {
    /// Path to an audio asset (any symphonia-supported container).
    pub asset_path: PathBuf,
    /// Unique cue id — used by ducking targets to reference this cue.
    pub id: String,
    /// First frame this cue starts producing audio.
    pub start_frame: u32,
    /// Cue duration in frames.
    pub duration_frames: u32,
    /// Linear gain multiplier (1.0 = unity).
    pub volume: f32,
    /// Stereo pan (-1.0 = full left, 0 = center, +1.0 = full right).
    pub pan: f32,
    /// Fade-in length in frames (linear ramp 0 → volume).
    pub fade_in_frames: u32,
    /// Fade-out length in frames (linear ramp volume → 0).
    pub fade_out_frames: u32,
    /// Cue ids to duck while this cue is playing.
    pub duck_targets: Vec<String>,
    /// Ducking depth in decibels (positive = louder reduction).
    pub duck_db: f32,
    /// When true, the mixer snaps `start_frame` to the nearest music
    /// onset within ±0.3s. Default false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub align_to_beat: bool,
}

/// Whole composition input.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Composition {
    /// Output frame width in pixels.
    pub width: u32,
    /// Output frame height in pixels.
    pub height: u32,
    /// Frame rate (frames per second).
    pub fps: u32,
    /// Total composition length in frames.
    pub duration_frames: u32,
    /// Aspect ratio for this composition. Informational at the moment —
    /// drives the safe-area math in [`crate::aspect::safe_areas`] and
    /// the future multi-aspect render (wb-lnhl). `width` / `height`
    /// remain the source of truth for the actual pixel dimensions.
    /// Absent in older `comp.json` files; defaults to `None` for
    /// backwards compatibility (callers should treat that as 16:9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect: Option<crate::aspect::AspectRatio>,
    /// Scenes laid out on the timeline.
    pub scenes: Vec<SceneSpec>,
    /// Audio cues laid out on the timeline.
    #[serde(default)]
    pub audio_cues: Vec<AudioCueSpec>,
}

impl Composition {
    /// Parse a composition from a JSON file. Relative paths inside the file
    /// are resolved against the file's parent directory; that directory is
    /// returned alongside the composition for the caller to pass to
    /// [`render_composition`].
    pub fn from_json_path(
        path: impl AsRef<Path>,
    ) -> Result<(Self, PathBuf), RenderOfflineError> {
        let p = path.as_ref();
        let json = std::fs::read_to_string(p)?;
        let comp: Composition = serde_json::from_str(&json).map_err(|e| {
            RenderOfflineError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        })?;
        let dir = p.parent().unwrap_or(Path::new(".")).to_path_buf();
        Ok((comp, dir))
    }
}

/// Summary of a completed render, for diagnostics.
#[derive(Debug, Clone, Default)]
pub struct RenderStats {
    /// Total frames pushed to the encoder.
    pub video_frames: u64,
    /// Total audio samples (per channel) rendered.
    pub audio_samples_per_channel: u64,
    /// Wall-clock duration of the render, in milliseconds.
    pub elapsed_ms: u128,
    /// Output MP4 file size in bytes.
    pub mp4_bytes: u64,
    /// Output WAV file size in bytes (0 if no audio cues).
    pub wav_bytes: u64,
}

/// Errors that can happen during offline render.
#[derive(Debug, thiserror::Error)]
pub enum RenderOfflineError {
    /// File I/O failure (scene HTML missing, output path unwritable).
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Video encode error (rsmpeg/libav).
    #[error("video: {0}")]
    Video(#[from] VideoError),
    /// Audio decode / mix error (symphonia/rubato).
    #[error("audio: {0}")]
    Audio(#[from] crate::audio::AudioError),
    /// Composition references a frame past its declared duration.
    #[error("scene '{0}' extends past composition duration ({1} > {2} frames)")]
    SceneOverflow(String, u32, u32),
}

/// Render `comp` to an MP4 at `out_path` + a sibling WAV at the same stem.
///
/// `root_dir` is the directory all relative paths in the composition resolve
/// against (typically the parent dir of the JSON composition file, or the
/// caller's working directory for in-memory comps).
pub fn render_composition(
    comp: &Composition,
    root_dir: &Path,
    out_path: &Path,
) -> Result<RenderStats, RenderOfflineError> {
    let render_start = std::time::Instant::now();
    let mut stats = RenderStats::default();

    // Validate scenes fit within the timeline.
    for scene in &comp.scenes {
        let end = scene.start_frame + scene.duration_frames;
        if end > comp.duration_frames {
            return Err(RenderOfflineError::SceneOverflow(
                scene.html_path.to_string_lossy().into_owned(),
                end,
                comp.duration_frames,
            ));
        }
    }

    // 1. Open video encoder.
    let _ = std::fs::remove_file(out_path);
    let mut encoder = VideoEncoder::open(
        out_path,
        comp.width,
        comp.height,
        comp.fps,
        Codec::H264,
    )?;

    // 2. Cache loaded HtmlDocument per scene-index. Document is owned
    //    per-scene because Blitz mutations are scene-local; we never
    //    cross-tick state between scenes.
    let mut scene_state: HashMap<usize, SceneRuntime> = HashMap::new();

    // Long-lived renderer reused across all frames. Critical for GPU mode —
    // constructing VelloImageRenderer per frame would pay the wgpu device
    // init cost (~100ms) 480 times.
    let mut renderer = Renderer::new(comp.width, comp.height);

    // Per-scene shader-transition pipelines (built lazily). Same shader is
    // expensive to re-build per frame; building once at the transition's
    // first frame and caching by scene index amortizes the cost.
    let mut transitions: HashMap<usize, crate::shader::TransitionPipeline> = HashMap::new();
    let wgpu_pair = if comp.scenes.iter().any(|s| s.transition_in.is_some()) {
        crate::shader::create_wgpu()
    } else {
        None
    };

    // 3. Walk each frame in order.
    let bg_pixels = vec![0u8; (comp.width * comp.height * 4) as usize];
    for frame in 0..comp.duration_frames {
        let pixels = match active_scene(comp, frame) {
            None => bg_pixels.clone(),
            Some(scene_idx) => {
                let scene = &comp.scenes[scene_idx];
                let local_frame = frame - scene.start_frame;
                let local_t_secs = local_frame as f32 / comp.fps as f32;

                // Check for an active transition into this scene.
                let in_transition = scene
                    .transition_in
                    .as_ref()
                    .filter(|t| t.duration_secs > 0.0 && scene_idx > 0)
                    .map(|t| {
                        let dur = t.duration_secs;
                        let window_frames = (dur * comp.fps as f32) as u32;
                        (t, dur, window_frames)
                    });

                let in_window = in_transition
                    .as_ref()
                    .map(|(_, _, wf)| local_frame < *wf)
                    .unwrap_or(false);

                if in_window {
                    let (t_spec, dur, _wf) = in_transition.as_ref().unwrap();
                    let progress = (local_t_secs / dur).clamp(0.0, 1.0);

                    // Render frame B (this scene at local_t_secs).
                    let runtime_b = scene_state
                        .entry(scene_idx)
                        .or_insert_with(|| build_scene_runtime(scene, root_dir, comp.width, comp.height));
                    let frame_b = render_scene_frame(runtime_b, &mut renderer, local_frame, local_t_secs, comp.fps);

                    // Render frame A — the previous scene at its final
                    // settled frame. (Cheaper than re-ticking; the previous
                    // scene's motion has already settled by definition.)
                    let prev_scene = &comp.scenes[scene_idx - 1];
                    let prev_last_frame = prev_scene.duration_frames.saturating_sub(1);
                    let prev_last_local =
                        prev_last_frame as f32 / comp.fps as f32;
                    let runtime_a = scene_state.entry(scene_idx - 1).or_insert_with(|| {
                        build_scene_runtime(prev_scene, root_dir, comp.width, comp.height)
                    });
                    let frame_a = render_scene_frame(runtime_a, &mut renderer, prev_last_frame, prev_last_local, comp.fps);

                    // Build the pipeline lazily.
                    let pipeline = transitions.entry(scene_idx).or_insert_with(|| {
                        let (dev, q) = wgpu_pair
                            .as_ref()
                            .expect("wgpu_pair must be Some when transitions are present")
                            .clone();
                        let src = crate::shader::shady_source(&t_spec.shady)
                            .unwrap_or_else(|e| {
                                panic!(
                                    "transition compile failed for scene {scene_idx}: {e}\n\
                                     shady source:\n{}",
                                    t_spec.shady
                                )
                            });
                        crate::shader::TransitionPipeline::new(dev, q, comp.width, comp.height, &src)
                            .unwrap_or_else(|e| panic!("transition pipeline: {e}"))
                    });
                    let absolute_t = frame as f32 / comp.fps as f32;
                    pipeline.render(&frame_a, &frame_b, absolute_t, progress)
                } else {
                    let runtime = scene_state
                        .entry(scene_idx)
                        .or_insert_with(|| build_scene_runtime(scene, root_dir, comp.width, comp.height));
                    render_scene_frame(runtime, &mut renderer, local_frame, local_t_secs, comp.fps)
                }
            }
        };
        encoder.push_frame(&RgbaFrame::new(comp.width, comp.height, pixels))?;
    }
    encoder.finalize()?;
    stats.video_frames = comp.duration_frames as u64;
    stats.mp4_bytes = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);

    // 4. Audio: render to WAV alongside if any cues present.
    //
    // Cues come from two places: the manifest-level `comp.audio_cues` list
    // (from `index.html`'s top-level `<audio>` or a raw `comp.json`), and
    // per-scene `<audio>` elements embedded inside each scene's HTML. We
    // discover the latter by re-reading each scene file (cheap — already on
    // disk; build_scene_runtime reads it lazily for video anyway). Cues with
    // identical `(asset_path, start_frame)` are de-duplicated so a track
    // declared in both surfaces doesn't double-mix.
    let mut combined_cues: Vec<AudioCueSpec> = comp.audio_cues.clone();
    for (scene_idx, scene) in comp.scenes.iter().enumerate() {
        let scene_path = root_dir.join(&scene.html_path);
        let scene_html = match std::fs::read_to_string(&scene_path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        match crate::compose::extract_scene_audio_cues(
            &scene_html,
            scene,
            scene_idx,
            comp.fps,
            comp.duration_frames,
        ) {
            Ok(scene_cues) if !scene_cues.is_empty() => {
                combined_cues = crate::compose::merge_dedup(&combined_cues, scene_cues);
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!(
                    "warning: scene {} audio extraction failed: {e}",
                    scene_path.display()
                );
            }
        }
    }

    if !combined_cues.is_empty() {
        let mut mixer = AudioMixer::new(48_000, comp.fps);
        for cue in &combined_cues {
            let resolved = root_dir.join(&cue.asset_path);
            mixer.add_cue(AudioCue {
                asset_path: resolved,
                id: cue.id.clone(),
                start_frame: cue.start_frame as u64,
                duration_frames: cue.duration_frames as u64,
                volume: cue.volume,
                pan: cue.pan,
                fade_in_frames: cue.fade_in_frames as u64,
                fade_out_frames: cue.fade_out_frames as u64,
                duck_targets: cue.duck_targets.clone(),
                duck_db: cue.duck_db,
                align_to_beat: cue.align_to_beat,
            })?;
        }
        let stereo = mixer.render(comp.duration_frames as u64)?;
        let wav_path = out_path.with_extension("wav");
        write_stereo_wav(&wav_path, &stereo, 48_000)?;
        stats.audio_samples_per_channel = (stereo.len() / 2) as u64;
        stats.wav_bytes = std::fs::metadata(&wav_path).map(|m| m.len()).unwrap_or(0);
    }

    stats.elapsed_ms = render_start.elapsed().as_millis();
    Ok(stats)
}

struct SceneRuntime {
    doc: HtmlDocument,
    /// Pre-decoded background-video frames, if the scene has `video_bg`.
    /// One RGBA buffer per source-clip frame, indexed by `clip_frame_idx`.
    video_bg_frames: Vec<Vec<u8>>,
    /// Native frame rate of the source clip. Used to map comp-frame
    /// indices to clip-frame indices time-correctly so a 16fps Wan clip
    /// composes properly under a 30fps composition.
    video_bg_native_fps: f32,
    /// Inline `<video>` elements discovered in the scene HTML. Each carries
    /// its own decoded frame buffer + timing; the per-frame loop seeks
    /// each one independently and swaps the buffer into the element's
    /// `SpecialElementData::Image` slot so blitz-paint's standard image
    /// path renders it.
    inline_videos: Vec<InlineVideo>,
}

fn build_scene_runtime(
    scene: &SceneSpec,
    root_dir: &Path,
    width: u32,
    height: u32,
) -> SceneRuntime {
    let resolved = root_dir.join(&scene.html_path);
    let html = std::fs::read_to_string(&resolved)
        .unwrap_or_else(|e| panic!("scene html unreadable {}: {e}", resolved.display()));
    // Set base_url to the scene file's absolute path as file:// so relative
    // <img src> / <link href> references resolve against the scene's dir.
    let absolute = std::fs::canonicalize(&resolved).unwrap_or(resolved.clone());
    let base_url = url::Url::from_file_path(&absolute)
        .ok()
        .map(|u| u.to_string());
    let mut doc = load_html_with_base(&html, width, height, base_url);
    let scene_dir = absolute.parent().unwrap_or(root_dir).to_path_buf();
    let inline_videos = discover_and_seed(doc.as_mut(), &scene_dir);
    // Re-resolve layout in case any inline-video element's intrinsic image
    // slot mutated the tree's replaced-content shape.
    if !inline_videos.is_empty() {
        doc.as_mut().resolve(0.0);
    }

    // Decode the background video once if present. Scales any source size to
    // our comp's (width, height) via swscale (already happens in
    // decode_rgba_frames). Frames are RGBA8.
    let (video_bg_frames, video_bg_native_fps) = if let Some(bg_path) = scene.video_bg.as_ref() {
        let resolved = root_dir.join(bg_path);
        // rsmpeg / libavformat wants an absolute path; canonicalize so we
        // don't depend on cwd matching root_dir.
        let absolute = std::fs::canonicalize(&resolved).unwrap_or(resolved.clone());
        match decode_rgba_frames(&absolute) {
            Ok((vw, vh, native_fps, frames)) => {
                if vw != width || vh != height {
                    eprintln!(
                        "warning: video_bg {} is {}x{} but comp is {}x{} — using as-is",
                        absolute.display(), vw, vh, width, height
                    );
                }
                (frames, native_fps)
            }
            Err(e) => {
                eprintln!(
                    "warning: video_bg {} decode failed: {e}",
                    absolute.display()
                );
                (Vec::new(), 30.0)
            }
        }
    } else {
        (Vec::new(), 30.0)
    };

    SceneRuntime { doc, video_bg_frames, video_bg_native_fps, inline_videos }
}

/// Sample the scene's video_bg at a given local-scene-frame, mapping
/// time-correctly from the comp's fps to the clip's native fps. When the
/// clip's duration is shorter than the scene, the *last clip frame is
/// held* (no loop) — looping a stock or generated clip produces a
/// jarring jump that's almost never what the author wanted. Returns
/// `None` when the scene has no video_bg.
fn sample_video_bg(rt: &SceneRuntime, local_frame: u32, comp_fps: u32) -> Option<&[u8]> {
    if rt.video_bg_frames.is_empty() {
        return None;
    }
    let t_secs = local_frame as f32 / comp_fps.max(1) as f32;
    let clip_idx = (t_secs * rt.video_bg_native_fps).floor() as usize;
    let last = rt.video_bg_frames.len() - 1;
    let idx = clip_idx.min(last);
    Some(&rt.video_bg_frames[idx])
}

/// Alpha-composite `fg` over `bg` (standard "over" operator, straight alpha).
/// Both buffers must be the same dimensions; output has alpha=255.
fn compose_over(bg: &[u8], fg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bg.len());
    for (b, f) in bg.chunks_exact(4).zip(fg.chunks_exact(4)) {
        let a = f[3] as u32;
        let inv = 255 - a;
        out.push(((f[0] as u32 * a + b[0] as u32 * inv) / 255) as u8);
        out.push(((f[1] as u32 * a + b[1] as u32 * inv) / 255) as u8);
        out.push(((f[2] as u32 * a + b[2] as u32 * inv) / 255) as u8);
        out.push(255);
    }
    out
}

/// Render a scene to RGBA — picks the video_bg + transparent HTML compose
/// path when applicable, falls back to the plain opaque HTML render.
fn render_scene_frame(
    runtime: &mut SceneRuntime,
    renderer: &mut Renderer,
    local_frame: u32,
    local_t_secs: f32,
    comp_fps: u32,
) -> Vec<u8> {
    // Refresh inline <video> frames before style resolution so the new
    // RasterImageData drives any object-fit math + layout cascades.
    if !runtime.inline_videos.is_empty() {
        update_inline_video_frames(
            runtime.doc.as_mut(),
            &runtime.inline_videos,
            local_t_secs,
        );
    }
    // Drive Stylo's CSS animation engine. `resolve(now)` walks active
    // @keyframes + transition sets and recomputes styles for time
    // `now`.
    runtime.doc.as_mut().resolve(local_t_secs as f64);
    if let Some(bg) = sample_video_bg(runtime, local_frame, comp_fps) {
        let bg_owned = bg.to_vec();
        let fg = renderer.render_transparent(runtime.doc.as_mut());
        compose_over(&bg_owned, &fg)
    } else {
        renderer.render(runtime.doc.as_mut())
    }
}

fn active_scene(comp: &Composition, frame: u32) -> Option<usize> {
    comp.scenes.iter().position(|s| {
        frame >= s.start_frame && frame < s.start_frame + s.duration_frames
    })
}

/// Write a stereo f32 buffer to a 16-bit PCM WAV file. Pure-Rust — no
/// `hound` dep needed for this much.
fn write_stereo_wav(path: &Path, samples: &[f32], sample_rate: u32) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::File::create(path)?;
    let num_samples = samples.len() as u32;
    let byte_rate = sample_rate * 2 * 16 / 8;
    let block_align = 2u16 * 16 / 8;
    let data_size = num_samples * 2;
    let chunk_size = 36 + data_size;

    f.write_all(b"RIFF")?;
    f.write_all(&chunk_size.to_le_bytes())?;
    f.write_all(b"WAVE")?;
    // fmt chunk
    f.write_all(b"fmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&2u16.to_le_bytes())?; // 2 channels
    f.write_all(&sample_rate.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?; // bits per sample
    // data chunk
    f.write_all(b"data")?;
    f.write_all(&data_size.to_le_bytes())?;
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let int = (clamped * i16::MAX as f32) as i16;
        f.write_all(&int.to_le_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_scene_picks_right_index() {
        let comp = Composition {
            width: 64, height: 64, fps: 30, duration_frames: 30,
            scenes: vec![
                SceneSpec {
                    html_path: PathBuf::from("a.html"),
                    start_frame: 0, duration_frames: 10, transition_in: None, video_bg: None,
                },
                SceneSpec {
                    html_path: PathBuf::from("b.html"),
                    start_frame: 10, duration_frames: 10, transition_in: None, video_bg: None,
                },
            ],
            aspect: None,
            audio_cues: vec![],
        };
        assert_eq!(active_scene(&comp, 0), Some(0));
        assert_eq!(active_scene(&comp, 9), Some(0));
        assert_eq!(active_scene(&comp, 10), Some(1));
        assert_eq!(active_scene(&comp, 19), Some(1));
        assert_eq!(active_scene(&comp, 20), None);
    }

    #[test]
    fn scene_overflow_detected() {
        let comp = Composition {
            width: 64, height: 64, fps: 30, duration_frames: 10,
            scenes: vec![SceneSpec {
                html_path: PathBuf::from("a.html"),
                start_frame: 5, duration_frames: 10, transition_in: None, video_bg: None,
            }],
            aspect: None,
            audio_cues: vec![],
        };
        let err = render_composition(
            &comp,
            Path::new("."),
            Path::new("/tmp/gamut-overflow.mp4"),
        )
        .unwrap_err();
        assert!(matches!(err, RenderOfflineError::SceneOverflow(_, 15, 10)));
    }

    #[test]
    fn renders_two_scenes_back_to_back() {
        // Write two scene HTML files.
        let tmp = std::env::temp_dir().join("gamut-orchestrator-test");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("a.html"),
            r#"<!doctype html><html><body style="background:#0a0">A</body></html>"#,
        ).unwrap();
        std::fs::write(
            tmp.join("b.html"),
            r#"<!doctype html><html><body style="background:#00a">B</body></html>"#,
        ).unwrap();

        let comp = Composition {
            width: 64, height: 64, fps: 30, duration_frames: 6,
            scenes: vec![
                SceneSpec {
                    html_path: PathBuf::from("a.html"),
                    start_frame: 0, duration_frames: 3, transition_in: None, video_bg: None,
                },
                SceneSpec {
                    html_path: PathBuf::from("b.html"),
                    start_frame: 3, duration_frames: 3, transition_in: None, video_bg: None,
                },
            ],
            aspect: None,
            audio_cues: vec![],
        };
        let out = tmp.join("out.mp4");
        let stats = render_composition(&comp, &tmp, &out).expect("render");
        assert_eq!(stats.video_frames, 6);
        assert!(stats.mp4_bytes > 100);
        assert_eq!(stats.audio_samples_per_channel, 0);
    }

    #[test]
    fn composition_aspect_round_trips_through_serde() {
        use crate::aspect::AspectRatio;

        let comp = Composition {
            width: 720,
            height: 1280,
            fps: 30,
            duration_frames: 30,
            aspect: Some(AspectRatio::Vertical9x16),
            scenes: vec![],
            audio_cues: vec![],
        };
        let json = serde_json::to_string(&comp).unwrap();
        assert!(json.contains("\"aspect\":\"9:16\""));
        let back: Composition = serde_json::from_str(&json).unwrap();
        assert_eq!(back.aspect, Some(AspectRatio::Vertical9x16));

        // Omitting `aspect` in the JSON is fine — `#[serde(default)]`
        // keeps older comp.json files compatible.
        let legacy = r#"{
            "width": 1280, "height": 720, "fps": 30, "duration_frames": 1,
            "scenes": []
        }"#;
        let comp: Composition = serde_json::from_str(legacy).unwrap();
        assert_eq!(comp.aspect, None);

        // Skipped on serialization when None — no aspect field leaks
        // into freshly-written comp.json files that don't set one.
        let json = serde_json::to_string(&comp).unwrap();
        assert!(!json.contains("aspect"));
    }
}
