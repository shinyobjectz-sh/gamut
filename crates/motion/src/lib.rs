//! MOTION.md parser, cascade resolver, and front-matter accessors.
//!
//! See `packages/gamut/crates/motion/MOTION.md/SPEC.md` for the file format. Cascade order is
//! user → project → composition, narrower scopes win. `extends:` pulls in
//! another file under the level. `inherits: false` cuts the cascade above.

mod cascade;
mod discovery;
mod error;
mod motion;
mod parser;

pub use cascade::merge;
pub use discovery::{discover, ResolvedPaths};
pub use error::MotionError;
pub use motion::Motion;
pub use parser::{extract_inline_yaml, load_with_extends};

use std::path::Path;

/// Resolve the active MOTION.md for a given composition path.
///
/// Walks user → project → composition. Each level may set `extends:` (loaded
/// first, merged under) or `inherits: false` (drops everything broader).
/// Returns the merged `Motion`. If no files exist, returns `Motion::empty()`.
pub fn resolve(composition_path: &Path) -> Result<Motion, MotionError> {
    let paths = discover(composition_path)?;
    let mut acc = Motion::empty();

    for level_path in &paths.levels {
        let loaded = parser::load_with_extends(level_path, &mut Vec::new())?;
        if !loaded.inherits() {
            acc = loaded;
        } else {
            acc = acc.merge(loaded);
        }
    }

    // If the composition path itself is an HTML file with an inline
    // `<script type="application/yaml" id="motion">` block, that overrides
    // the sibling MOTION.md (most-local wins).
    if is_html_file(composition_path) {
        if let Some(inline) = Motion::from_html_file(composition_path)? {
            if !inline.inherits() {
                acc = inline;
            } else {
                acc = acc.merge(inline);
            }
        }
    }

    Ok(acc)
}

fn is_html_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase),
        Some(ref ext) if ext == "html" || ext == "htm"
    )
}
