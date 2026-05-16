//! ffmpeg-backed frame sampler. Used by every analysis stage that needs
//! to walk a clip at a fixed cadence — DINO + heads at the analysis
//! resolution, OCR at native resolution (so text stays readable).
//!
//! Spawns one `ffmpeg -vf fps=N,scale=…` process per sampler. Output is
//! a tight stream of RGB24 bytes at the configured size. Sample index ×
//! every_ms gives an exact timestamp for each frame, no PTS math.

use anyhow::{anyhow, Result};
use std::io::Read;
use std::process::{Child, ChildStdout, Command, Stdio};

#[derive(serde::Deserialize)]
struct FfprobeOut {
    streams: Vec<FfprobeStream>,
    #[serde(default)] format: Option<FfprobeFormat>,
}

#[derive(serde::Deserialize)]
struct FfprobeStream {
    width:        Option<u32>,
    height:       Option<u32>,
    #[serde(rename = "codec_type")]
    codec_type:   Option<String>,
    #[serde(rename = "r_frame_rate")]
    r_frame_rate: Option<String>,
}

#[derive(serde::Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ClipDims {
    pub width:       u32,
    pub height:      u32,
    pub fps:         f32,
    pub duration_ms: u64,
}

pub fn probe(path: &str) -> Result<ClipDims> {
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-print_format", "json",
               "-show_streams", "-show_format"])
        .arg(path)
        .output()
        .map_err(|e| anyhow!("ffprobe spawn: {e}"))?;
    if !probe.status.success() {
        return Err(anyhow!("ffprobe {path}: {}",
            String::from_utf8_lossy(&probe.stderr)));
    }
    let parsed: FfprobeOut = serde_json::from_slice(&probe.stdout)
        .map_err(|e| anyhow!("ffprobe parse: {e}"))?;
    let v = parsed.streams.iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| anyhow!("no video stream"))?;

    let fps = v.r_frame_rate.as_deref()
        .and_then(|r| {
            let mut p = r.split('/');
            Some((p.next()?.parse::<f32>().ok()?, p.next()?.parse::<f32>().ok()?))
        })
        .map(|(n, d)| if d > 0.0 { n / d } else { 30.0 })
        .unwrap_or(30.0);

    let duration_ms = parsed.format.as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|d| d.parse::<f64>().ok())
        .map(|s| (s * 1000.0) as u64)
        .unwrap_or(0);

    Ok(ClipDims {
        width:  v.width .ok_or_else(|| anyhow!("no width"))?,
        height: v.height.ok_or_else(|| anyhow!("no height"))?,
        fps,
        duration_ms,
    })
}

pub struct SampledFrame {
    pub timestamp_ms: u64,
    pub width:        u32,        // delivered frame width  (after scale)
    pub height:       u32,        // delivered frame height (after scale)
    pub native_w:     u32,        // source video width  (for bbox mapping)
    pub native_h:     u32,        // source video height (for bbox mapping)
    pub rgb:          Vec<u8>,
}

pub struct Sampler {
    child:          Child,
    stdout:         ChildStdout,
    every_ms:       u64,
    sample_idx:     u64,
    width:          u32,
    height:         u32,
    native_w:       u32,
    native_h:       u32,
    bytes_per_frame: usize,
}

impl Sampler {
    /// Open a sampler that emits frames at `every_ms` cadence. If
    /// `target_size` is Some(N), each frame is scaled to N×N (square).
    /// If None, frames are delivered at the source's native resolution.
    pub fn open(path: &str, every_ms: u64, target_size: Option<u32>) -> Result<Self> {
        let dims = probe(path)?;
        let (width, height) = match target_size {
            Some(n) => (n, n),
            None    => (dims.width, dims.height),
        };

        let fps_num = 1000_u64;
        let fps_den = every_ms.max(1);
        let vf = match target_size {
            Some(n) => format!("fps={fps_num}/{fps_den},scale={n}:{n}"),
            None    => format!("fps={fps_num}/{fps_den}"),
        };

        let mut child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error",
                   "-i", path,
                   "-vf", &vf,
                   "-f", "rawvideo",
                   "-pix_fmt", "rgb24",
                   "-an",
                   "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| anyhow!("ffmpeg spawn failed: {e}"))?;
        let stdout = child.stdout.take()
            .ok_or_else(|| anyhow!("ffmpeg has no stdout"))?;

        Ok(Self {
            child, stdout, every_ms,
            sample_idx: 0,
            width, height,
            native_w: dims.width, native_h: dims.height,
            bytes_per_frame: width as usize * height as usize * 3,
        })
    }

    pub fn next_frame(&mut self) -> Result<Option<SampledFrame>> {
        let mut buf = vec![0u8; self.bytes_per_frame];
        let mut filled = 0;
        while filled < self.bytes_per_frame {
            match self.stdout.read(&mut buf[filled..]) {
                Ok(0) => {
                    let status = self.child.wait()?;
                    if !status.success() && filled == 0 {
                        let mut err = String::new();
                        if let Some(mut s) = self.child.stderr.take() {
                            let _ = s.read_to_string(&mut err);
                        }
                        return Err(anyhow!("ffmpeg failed: {err}"));
                    }
                    return Ok(None);
                }
                Ok(n) => filled += n,
                Err(e) => return Err(anyhow!("ffmpeg stdout read: {e}")),
            }
        }
        let timestamp_ms = self.sample_idx * self.every_ms;
        self.sample_idx += 1;
        Ok(Some(SampledFrame {
            timestamp_ms,
            width:    self.width,
            height:   self.height,
            native_w: self.native_w,
            native_h: self.native_h,
            rgb:      buf,
        }))
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
