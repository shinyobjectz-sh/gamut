//! Corpus loader. The corpus is the seed input set under
//! `corpus/`: briefs, asset-maps, brand-kits, frames, clips. Every
//! scenario references corpus items by stable id.
//!
//! Hash-pinning: large binaries (clips, frames) carry a SHA-256 in
//! a sibling `.sha256` file. The loader verifies on read so a
//! mutated fixture can't silently change scenario outcomes.

use std::path::{Path, PathBuf};

use anyhow::Context;

pub struct CorpusRoot {
    pub root: PathBuf,
}

impl CorpusRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn brief_path(&self, id: &str) -> PathBuf {
        self.root.join("briefs").join(format!("{id}.toml"))
    }
    pub fn asset_map_path(&self, id: &str) -> PathBuf {
        self.root.join("asset-maps").join(format!("{id}.jsonc"))
    }
    pub fn brand_kit_path(&self, id: &str) -> PathBuf {
        self.root.join("brand-kits").join(format!("{id}.toml"))
    }
    pub fn frame_path(&self, id: &str) -> PathBuf {
        self.root.join("frames").join(format!("{id}.png"))
    }
    pub fn clip_path(&self, id: &str) -> PathBuf {
        self.root.join("clips").join(format!("{id}.mp4"))
    }

    /// Read a binary from `corpus/`, verifying its `.sha256` sidecar
    /// if one exists. Missing sidecar = warning, not error (lets you
    /// add a fixture before pinning it).
    pub fn read_pinned(&self, path: &Path) -> anyhow::Result<Vec<u8>> {
        let bytes =
            std::fs::read(path).with_context(|| format!("read corpus file {}", path.display()))?;
        let sidecar = path.with_extension(format!(
            "{}.sha256",
            path.extension().and_then(|s| s.to_str()).unwrap_or("")
        ));
        if sidecar.exists() {
            let want = std::fs::read_to_string(&sidecar)?
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            let got = sha2_hex(&bytes);
            if want != got {
                anyhow::bail!(
                    "corpus hash mismatch for {}: expected {want}, got {got}",
                    path.display(),
                );
            }
        } else {
            tracing::warn!(
                "corpus file {} has no .sha256 sidecar — not pinned",
                path.display()
            );
        }
        Ok(bytes)
    }
}

pub fn sha2_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    hex_lower(&h.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
