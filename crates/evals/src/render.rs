//! ffmpeg fast-check render — turns a Vec of `SceneGraph` (one per
//! scene) into a real `.mp4` file the vision judge can rate.
//!
//! Approach: rasterise each scene's graph to an RGB8 frame via
//! `gamut::compose::scene_graph::render_to_frame`, write each as
//! a PNG, then call ffmpeg's concat-demuxer to stitch them with
//! per-scene durations. Each scene becomes a still-image segment;
//! transitions between scenes are hard cuts. Good enough for the
//! judge to verify layout / contrast / role-driven framing without
//! requiring a full per-frame compositor.
//!
//! Why a still slideshow rather than animated frames? The wireframe
//! layer doesn't model motion; it ships geometry. Phase 4
//! (WebCodecs golden) covers the per-frame motion-graphic surface
//! through the real Tauri renderer; this layer is a CI-safe
//! standalone fallback.
//!
//! Dependency: a system-wide `ffmpeg` binary on PATH. If missing,
//! `render` returns a typed error so the runner can mark the L2
//! step deferred (rather than failing) on machines without ffmpeg.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;

use gamut::compose::scene_graph::{render_to_frame, SceneGraph};

/// Render a sequence of (graph, duration_ms) pairs into a single
/// mp4 at `out_path`. Returns the path on success.
pub fn render_slideshow(
    scenes: &[(SceneGraph, u32)],
    out_path: &Path,
    fps: u32,
) -> anyhow::Result<PathBuf> {
    if scenes.is_empty() {
        anyhow::bail!("render_slideshow: empty scene list");
    }
    if !ffmpeg_available() {
        anyhow::bail!(
            "render_slideshow: ffmpeg not on PATH — install ffmpeg \
             (`brew install ffmpeg` on macOS) or run the eval at \
             --layer pipeline (skips render)."
        );
    }

    let work_dir = out_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("out_path has no parent"))?
        .join(".render-tmp");
    std::fs::create_dir_all(&work_dir)?;

    // Write one PNG per scene + a concat manifest. Each frame gets
    // an eval-only scene marker (a small colored corner badge with
    // a numeric label) so the vision judge can see scene transitions
    // even when the underlying wireframe is geometrically identical.
    // The marker is drawn outside the wireframe rasterizer so the
    // wireframe layer's contract — "geometry only" — is unchanged.
    let mut manifest = String::new();
    let n = scenes.len();
    for (i, (graph, duration_ms)) in scenes.iter().enumerate() {
        let mut frame = render_to_frame(graph);
        draw_scene_marker(&mut frame.rgb, frame.width, frame.height, i, n);
        let png_rel = format!("scene-{:02}.png", i + 1);
        let png = work_dir.join(&png_rel);
        write_rgb8_as_png(&png, frame.width, frame.height, &frame.rgb)?;
        // ffmpeg concat-demuxer format. Paths are relative to
        // manifest location to dodge whitespace / quoting issues.
        let dur_secs = (*duration_ms as f64) / 1000.0;
        manifest.push_str(&format!("file '{png_rel}'\nduration {dur_secs}\n"));
    }
    // No trailing duplicate. The historic ffmpeg-concat advice to
    // repeat the last file with no duration was for VFR output; with
    // -fps_mode cfr + -r the encoder honours the final `duration`
    // line directly. Adding the duplicate (with no duration of its
    // own) holds it for an extra ~1s plus whatever ffmpeg's default
    // image still-time evaluates to, inflating the total duration.
    let manifest_path = work_dir.join("concat.txt");
    std::fs::write(&manifest_path, &manifest)?;

    // Encode. Force the output framerate so each still occupies
    // exactly its declared duration; libx264 + yuv420p for broad
    // compatibility (Gemini multimodal accepts mp4 / video/mp4).
    let status = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "warning"])
        .args(["-f", "concat", "-safe", "0"])
        .arg("-i")
        .arg(&manifest_path)
        // Constant-framerate output: the concat demuxer drives input
        // timing per the manifest's `duration` lines; -r forces the
        // encoder to emit frames at `fps` regardless. `-fps_mode cfr`
        // is the modern replacement for `-vsync cfr` (deprecated in
        // ffmpeg 7 / removed in 8).
        .args(["-fps_mode", "cfr"])
        .args(["-r", &fps.to_string()])
        .args(["-pix_fmt", "yuv420p"])
        .args(["-c:v", "libx264", "-preset", "veryfast"])
        .arg(out_path)
        .status()
        .context("spawn ffmpeg")?;
    if !status.success() {
        anyhow::bail!("ffmpeg exited {status}");
    }

    // Cleanup intermediate PNGs unless KEEP_RENDER_TMP=1 is set
    // (handy for debugging the rasteriser when an output looks off).
    if std::env::var("KEEP_RENDER_TMP").is_err() {
        let _ = std::fs::remove_dir_all(&work_dir);
    }

    Ok(out_path.to_path_buf())
}

/// Eval-only visual marker: paints a horizontal progress band along
/// the bottom of the frame whose filled fraction is `i / n_scenes`,
/// plus a small colored corner badge whose hue rotates with the
/// scene index. Together they let the vision judge tell scenes
/// apart even when the wireframe content is identical.
///
/// Why not put this in the wireframe layer? Because the wireframe
/// layer is a pure geometry surface — its consumers (compose tests,
/// renderer wireframe overlay) don't want eval-visualisation
/// pollution. This is render-time visualisation of *which scene
/// you're looking at*, not part of the composition.
fn draw_scene_marker(rgb: &mut [u8], w: u32, h: u32, scene_idx: usize, n: usize) {
    let w = w as usize;
    let h = h as usize;
    if w == 0 || h == 0 || rgb.len() != w * h * 3 {
        return;
    }

    // Per-scene hue: 8 distinct colours cycled by index so the badge
    // changes between scenes regardless of geometry.
    let palette: [[u8; 3]; 8] = [
        [220, 60, 60],  // red
        [220, 140, 40], // orange
        [220, 200, 40], // yellow-ish
        [60, 200, 80],  // green
        [40, 180, 220], // cyan
        [60, 90, 220],  // blue
        [180, 60, 220], // purple
        [220, 60, 160], // magenta
    ];
    let badge = palette[scene_idx % palette.len()];

    // Top-right badge: 12% wide × 8% tall corner block.
    let bw = (w * 12 / 100).max(8);
    let bh = (h * 8 / 100).max(6);
    let bx = w.saturating_sub(bw + 4);
    let by = 4;
    fill_rect(rgb, w, h, bx, by, bw, bh, badge);

    // Bottom progress bar: full width, 3% tall. Filled fraction is
    // (scene_idx + 1) / n so scene-01 is partial, last scene full.
    let bar_h = (h * 3 / 100).max(3);
    let bar_y = h.saturating_sub(bar_h + 2);
    let bar_x = 0;
    let frac = ((scene_idx + 1) as f32) / (n.max(1) as f32);
    let bar_w = ((w as f32) * frac).round() as usize;
    fill_rect(rgb, w, h, bar_x, bar_y, bar_w, bar_h, badge);
    // Track (unfilled portion) drawn in dark grey so the bar is
    // visible against the wireframe's light background.
    if bar_w < w {
        fill_rect(
            rgb,
            w,
            h,
            bar_x + bar_w,
            bar_y,
            w - bar_w,
            bar_h,
            [60, 60, 60],
        );
    }
}

fn fill_rect(
    rgb: &mut [u8],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    fw: usize,
    fh: usize,
    color: [u8; 3],
) {
    let x1 = (x + fw).min(w);
    let y1 = (y + fh).min(h);
    for yy in y..y1 {
        for xx in x..x1 {
            let idx = (yy * w + xx) * 3;
            rgb[idx] = color[0];
            rgb[idx + 1] = color[1];
            rgb[idx + 2] = color[2];
        }
    }
}

fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn write_rgb8_as_png(path: &Path, width: u32, height: u32, rgb: &[u8]) -> anyhow::Result<()> {
    if rgb.len() != (width as usize) * (height as usize) * 3 {
        anyhow::bail!(
            "rgb buffer size mismatch: got {}, expected {}*{}*3 = {}",
            rgb.len(),
            width,
            height,
            (width as usize) * (height as usize) * 3,
        );
    }
    let img = image::RgbImage::from_raw(width, height, rgb.to_vec())
        .ok_or_else(|| anyhow::anyhow!("RgbImage::from_raw failed"))?;
    img.save_with_format(path, image::ImageFormat::Png)
        .with_context(|| format!("write png {}", path.display()))?;
    Ok(())
}
