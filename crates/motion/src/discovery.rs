//! Cascade discovery: locate user, project, and composition MOTION.md files.

use crate::error::MotionError;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct ResolvedPaths {
    pub user: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub composition: Option<PathBuf>,
    /// Ordered broadest -> narrowest, only present scopes included.
    pub levels: Vec<PathBuf>,
}

pub fn discover(composition_path: &Path) -> Result<ResolvedPaths, MotionError> {
    let user = find_user();
    let project = find_project(composition_path);
    let composition = find_composition(composition_path, project.as_deref());

    // De-dupe: if composition_path's MOTION.md *is* the project MOTION.md,
    // don't list it twice.
    let composition = composition.filter(|c| Some(c) != project.as_ref());

    let levels = [user.clone(), project.clone(), composition.clone()]
        .into_iter()
        .flatten()
        .collect();

    Ok(ResolvedPaths {
        user,
        project,
        composition,
        levels,
    })
}

fn find_user() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let path = home.join(".colorwave").join("MOTION.md");
    path.exists().then_some(path)
}

/// Walk up from `start` looking for a directory containing `colorwave.toml`.
/// If found, return the `MOTION.md` at that directory (if it exists).
fn find_project(start: &Path) -> Option<PathBuf> {
    let mut current: PathBuf = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };

    loop {
        if current.join("colorwave.toml").exists() {
            let motion = current.join("MOTION.md");
            return motion.exists().then_some(motion);
        }
        match current.parent() {
            Some(p) if p != current => current = p.to_path_buf(),
            _ => return None,
        }
    }
}

/// Composition-level MOTION.md is a sibling of the composition file.
/// Returns None if the sibling doesn't exist or coincides with the project file.
fn find_composition(composition_path: &Path, project: Option<&Path>) -> Option<PathBuf> {
    let dir = if composition_path.is_dir() {
        composition_path.to_path_buf()
    } else {
        composition_path.parent()?.to_path_buf()
    };
    let motion = dir.join("MOTION.md");
    if !motion.exists() {
        return None;
    }
    if let Some(p) = project {
        if motion == *p {
            return None;
        }
    }
    Some(motion)
}
