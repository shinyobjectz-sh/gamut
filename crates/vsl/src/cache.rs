//! Sled-backed persistent feature cache. Keyed by `featureHash`, which is
//! sha256(clip_id || frame_idx || head_name || dino_version). Values are
//! raw f16/f32 tensor bytes.
//!
//! The cache is the *only* place DINO features live — we never round-trip
//! them through Convex. Convex stores the hash; the editor and worker both
//! read tensors from the cache directly when they need them (head training,
//! similarity-based tracking, etc.).

use anyhow::Result;
use sled::Db;
use std::path::Path;

pub struct Cache {
    db: Db,
}

impl Cache {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let db = sled::open(dir.as_ref())?;
        Ok(Self { db })
    }

    pub fn put(&self, hash: &str, bytes: &[u8]) -> Result<()> {
        self.db.insert(hash.as_bytes(), bytes)?;
        Ok(())
    }

    pub fn get(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.db.get(hash.as_bytes())?.map(|v| v.to_vec()))
    }

    pub fn flush(&self) -> Result<()> {
        self.db.flush()?;
        Ok(())
    }
}

pub fn feature_hash(clip_id: &str, frame_idx: u32, head: &str, dino_version: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(clip_id.as_bytes());
    h.update(b"|");
    h.update(frame_idx.to_le_bytes());
    h.update(b"|");
    h.update(head.as_bytes());
    h.update(b"|");
    h.update(dino_version.as_bytes());
    hex::encode(h.finalize())
}
